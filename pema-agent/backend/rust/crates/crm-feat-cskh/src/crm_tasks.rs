//! CSKH task queue, contact activities, assignee validation, and transactional task resolution
//! with inline appointment booking (advisory locking + domain conflict validation + L3 outbox).
//!
//! 1:1 Rust port of `pema/clinic/actions/crm_tasks.py` and the transactional booking helper
//! `pema/clinic/actions/appointments.py::book_in_session`.

use std::str::FromStr;

use chrono::{DateTime, Duration, NaiveDate, NaiveTime, TimeZone, Utc};
use crm_auth_http::extractors::VALIDATION_FAILED_MESSAGE;
use crm_contracts::appointments::{AppointmentCreate, AppointmentStatus as WireAppointmentStatus};
use crm_contracts::common::{to_vn, JsonObject, Page, VN_TZ};
use crm_contracts::crm::{
    CrmActivityCreate, CrmActivityOut, CrmChannel, CrmOutcome, CrmTaskOut, CrmTaskResolve, RuleKey,
    TaskPriority, TaskStatus,
};
use crm_contracts::errors::{DomainError, DomainResult, ErrorCode};
use crm_contracts::{is_doctor_scoped, require, ActionContext, Permission, Role, Settings};
use crm_db_core::{
    audit, check_version, enqueue_appointment_event_tx, load_assignable_user_tx, load_patient_tx,
    map_db_err, map_pure_domain_err, not_found, now_utc, require_patient_access, version_conflict,
    AppointmentEventSnapshot, ClinicDb, FREE_APPOINTMENT_STATUSES,
};
use crm_domain::appointments::{
    block_error, conflict_error, find_block, find_conflict, find_room_busy, room_busy_error,
    validate_slot, AppointmentStatus as DomainAppointmentStatus, BlockWindow, RoomSlot, Slot,
    MAX_DURATION_MIN, MIN_DURATION_MIN,
};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgExecutor, Postgres, QueryBuilder, Row, Transaction};
use uuid::Uuid;

/// Task statuses that can still be resolved (`open`, `rescheduled`).
pub const OPEN_STATUSES: [&str; 2] = [TaskStatus::Open.as_str(), TaskStatus::Rescheduled.as_str()];

/// Only D+7 medical review tasks are visible/resolvable by a doctor.
pub const DOCTOR_TASK_RULE: &str = RuleKey::D7.as_str();

/// Roles eligible to become `patient.cs_owner_id` when taking over a task.
pub const CS_OWNER_ROLES: &[&str] = &[
    Role::CsStaff.as_str(),
    Role::Manager.as_str(),
    Role::Owner.as_str(),
];

/// Roles eligible to be assigned as the doctor on an appointment.
pub const DOCTOR_ROLES: &[&str] = &[Role::Doctor.as_str(), Role::Owner.as_str()];

/// Filter parameters for [`list_tasks`].
#[derive(Debug, Clone)]
pub struct ListTasksFilter {
    pub status: Option<TaskStatus>,
    pub rule_key: Option<RuleKey>,
    pub owner_user_id: Option<Uuid>,
    pub patient_id: Option<Uuid>,
    pub due_by: Option<NaiveDate>,
    pub limit: i64,
    pub offset: i64,
}

impl Default for ListTasksFilter {
    fn default() -> Self {
        Self {
            status: None,
            rule_key: None,
            owner_user_id: None,
            patient_id: None,
            due_by: None,
            limit: 50,
            offset: 0,
        }
    }
}

/// Filter parameters for [`list_activities`].
#[derive(Debug, Clone)]
pub struct ListActivitiesFilter {
    pub patient_id: Option<Uuid>,
    pub task_id: Option<Uuid>,
    pub limit: i64,
    pub offset: i64,
}

impl Default for ListActivitiesFilter {
    fn default() -> Self {
        Self {
            patient_id: None,
            task_id: None,
            limit: 50,
            offset: 0,
        }
    }
}

/// Result of [`resolve_task`] carrying post-commit side-effect metadata for the HTTP layer.
#[derive(Debug, Clone)]
pub struct ResolveTaskResult {
    pub task: CrmTaskOut,
    pub booked_appointment_id: Option<Uuid>,
    pub enqueued_agent_events: usize,
    pub replayed: bool,
}

#[derive(Debug, Clone)]
struct TaskDbRow {
    id: Uuid,
    patient_id: Uuid,
    rule_key: String,
    task_key: String,
    reason: String,
    priority: String,
    status: String,
    owner_user_id: Option<Uuid>,
    due_at: DateTime<Utc>,
    created_at: DateTime<Utc>,
    suggested_action: String,
    source_event_id: Option<String>,
    related_appointment_id: Option<Uuid>,
    resolution: Option<String>,
    resolved_at: Option<DateTime<Utc>>,
    version: i32,
}

impl<'r> FromRow<'r, PgRow> for TaskDbRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            patient_id: row.try_get("patient_id")?,
            rule_key: row.try_get("rule_key")?,
            task_key: row.try_get("task_key")?,
            reason: row.try_get("reason")?,
            priority: row.try_get("priority")?,
            status: row.try_get("status")?,
            owner_user_id: row.try_get("owner_user_id")?,
            due_at: row.try_get("due_at")?,
            created_at: row.try_get("created_at")?,
            suggested_action: row.try_get("suggested_action")?,
            source_event_id: row.try_get("source_event_id")?,
            related_appointment_id: row.try_get("related_appointment_id")?,
            resolution: row.try_get("resolution")?,
            resolved_at: row.try_get("resolved_at")?,
            version: row.try_get("version")?,
        })
    }
}

struct TaskWithMetaRow {
    task: TaskDbRow,
    patient_code: String,
    owner_name: Option<String>,
}

impl<'r> FromRow<'r, PgRow> for TaskWithMetaRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            task: TaskDbRow::from_row(row)?,
            patient_code: row.try_get("patient_code")?,
            owner_name: row.try_get("owner_name")?,
        })
    }
}

#[derive(Debug, Clone)]
struct ActivityDbRow {
    id: Uuid,
    patient_id: Uuid,
    task_id: Option<Uuid>,
    kind: String,
    channel: String,
    outcome: Option<String>,
    note: String,
    actor_user_id: Option<Uuid>,
    occurred_at: DateTime<Utc>,
    next_action_at: Option<DateTime<Utc>>,
    related_appointment_id: Option<Uuid>,
}

impl<'r> FromRow<'r, PgRow> for ActivityDbRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            patient_id: row.try_get("patient_id")?,
            task_id: row.try_get("task_id")?,
            kind: row.try_get("kind")?,
            channel: row.try_get("channel")?,
            outcome: row.try_get("outcome")?,
            note: row.try_get("note")?,
            actor_user_id: row.try_get("actor_user_id")?,
            occurred_at: row.try_get("occurred_at")?,
            next_action_at: row.try_get("next_action_at")?,
            related_appointment_id: row.try_get("related_appointment_id")?,
        })
    }
}

struct ActivityWithActorRow {
    activity: ActivityDbRow,
    actor_name: Option<String>,
}

impl<'r> FromRow<'r, PgRow> for ActivityWithActorRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            activity: ActivityDbRow::from_row(row)?,
            actor_name: row.try_get("actor_name")?,
        })
    }
}

struct CandidateApptRow {
    id: Uuid,
    patient_id: Uuid,
    doctor_id: Option<Uuid>,
    starts_at: DateTime<Utc>,
    duration_min: i32,
    status: String,
}

impl<'r> FromRow<'r, PgRow> for CandidateApptRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            patient_id: row.try_get("patient_id")?,
            doctor_id: row.try_get("doctor_id")?,
            starts_at: row.try_get("starts_at")?,
            duration_min: row.try_get("duration_min")?,
            status: row.try_get("status")?,
        })
    }
}

struct RoomBlockDbRow {
    day: NaiveDate,
    starts_at: NaiveTime,
    ends_at: NaiveTime,
    reason: String,
}

impl<'r> FromRow<'r, PgRow> for RoomBlockDbRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            day: row.try_get("day")?,
            starts_at: row.try_get("starts_at")?,
            ends_at: row.try_get("ends_at")?,
            reason: row.try_get("reason")?,
        })
    }
}

struct RoomApptDbRow {
    id: Uuid,
    starts_at: DateTime<Utc>,
    duration_min: i32,
    status: String,
}

impl<'r> FromRow<'r, PgRow> for RoomApptDbRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            starts_at: row.try_get("starts_at")?,
            duration_min: row.try_get("duration_min")?,
            status: row.try_get("status")?,
        })
    }
}

struct BookedApptRow {
    id: Uuid,
    version: i32,
}

impl<'r> FromRow<'r, PgRow> for BookedApptRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            version: row.try_get("version")?,
        })
    }
}

// ------------------------------------------------------------------------------------------- scoping

/// Append the doctor record-level scope condition on `clinic.patient` to a `QueryBuilder`
/// (`p_alias` is the patient table alias).
pub(crate) fn push_patient_scope_subquery<'a>(
    qb: &mut QueryBuilder<'a, Postgres>,
    ctx: &ActionContext,
    patient_id_expr: &str,
) {
    if !is_doctor_scoped(ctx) {
        return;
    }
    let Some(me) = ctx.actor_user_id else {
        qb.push(" AND FALSE");
        return;
    };
    qb.push(" AND ");
    qb.push(patient_id_expr);
    qb.push(" IN (SELECT p_scope.id FROM clinic.patient p_scope WHERE p_scope.clinic_id = ");
    qb.push_bind(ctx.clinic_id);
    qb.push(" AND (p_scope.doctor_id = ");
    qb.push_bind(me);
    qb.push(
        " OR EXISTS (SELECT 1 FROM clinic.appointment a_scope \
         WHERE a_scope.clinic_id = p_scope.clinic_id \
           AND a_scope.patient_id = p_scope.id \
           AND a_scope.doctor_id = ",
    );
    qb.push_bind(me);
    qb.push(" AND NOT (a_scope.status = ANY(");
    qb.push_bind(&FREE_APPOINTMENT_STATUSES[..]);
    qb.push(")))))");
}

/// Append `doctor_task_condition(ctx)` onto a `QueryBuilder` querying `clinic.crm_task`:
/// doctors see/resolve only `rule_key = 'd7'` tasks of patients in their scope.
pub(crate) fn push_doctor_task_condition<'a>(
    qb: &mut QueryBuilder<'a, Postgres>,
    ctx: &ActionContext,
    task_alias: &str,
) {
    if !is_doctor_scoped(ctx) {
        return;
    }
    qb.push(" AND ");
    qb.push(task_alias);
    qb.push(".rule_key = ");
    qb.push_bind(DOCTOR_TASK_RULE);
    let expr = format!("{task_alias}.patient_id");
    push_patient_scope_subquery(qb, ctx, &expr);
}

// ------------------------------------------------------------------------------------------- mappers

fn task_out(
    row: &TaskDbRow,
    patient_code: String,
    owner_name: Option<String>,
) -> DomainResult<CrmTaskOut> {
    let rule_key = RuleKey::from_str(&row.rule_key).map_err(|_| {
        tracing::error!(rule_key = %row.rule_key, "invalid rule_key in clinic.crm_task");
        DomainError::internal("Dữ liệu việc CSKH không hợp lệ.")
    })?;
    let priority = TaskPriority::from_str(&row.priority).map_err(|_| {
        tracing::error!(priority = %row.priority, "invalid priority in clinic.crm_task");
        DomainError::internal("Dữ liệu việc CSKH không hợp lệ.")
    })?;
    let status = TaskStatus::from_str(&row.status).map_err(|_| {
        tracing::error!(status = %row.status, "invalid status in clinic.crm_task");
        DomainError::internal("Dữ liệu việc CSKH không hợp lệ.")
    })?;
    Ok(CrmTaskOut {
        id: row.id,
        patient_id: row.patient_id,
        patient_code,
        rule_key,
        task_key: row.task_key.clone(),
        reason: row.reason.clone(),
        priority,
        status,
        owner_user_id: row.owner_user_id,
        owner_name,
        due_at: to_vn(row.due_at),
        created_at: to_vn(row.created_at),
        suggested_action: row.suggested_action.clone(),
        source_event_id: row.source_event_id.clone(),
        related_appointment_id: row.related_appointment_id,
        resolution: row.resolution.clone(),
        resolved_at: row.resolved_at.map(to_vn),
        version: row.version,
    })
}

fn activity_out(row: &ActivityDbRow, actor_name: Option<String>) -> DomainResult<CrmActivityOut> {
    let channel = CrmChannel::from_str(&row.channel).map_err(|_| {
        tracing::error!(channel = %row.channel, "invalid channel in clinic.crm_activity");
        DomainError::internal("Dữ liệu nhật ký liên hệ không hợp lệ.")
    })?;
    let outcome = match row.outcome.as_deref() {
        Some(raw) => Some(CrmOutcome::from_str(raw).map_err(|_| {
            tracing::error!(outcome = %raw, "invalid outcome in clinic.crm_activity");
            DomainError::internal("Dữ liệu nhật ký liên hệ không hợp lệ.")
        })?),
        None => None,
    };
    Ok(CrmActivityOut {
        id: row.id,
        patient_id: row.patient_id,
        task_id: row.task_id,
        kind: row.kind.clone(),
        channel,
        outcome,
        note: row.note.clone(),
        actor_user_id: row.actor_user_id,
        actor_name,
        occurred_at: to_vn(row.occurred_at),
        next_action_at: row.next_action_at.map(to_vn),
        related_appointment_id: row.related_appointment_id,
    })
}

fn parse_domain_appt_status(raw: &str) -> DomainResult<DomainAppointmentStatus> {
    match raw {
        "booked" => Ok(DomainAppointmentStatus::Booked),
        "confirmed" => Ok(DomainAppointmentStatus::Confirmed),
        "arrived" => Ok(DomainAppointmentStatus::Arrived),
        "in_progress" => Ok(DomainAppointmentStatus::InProgress),
        "completed" => Ok(DomainAppointmentStatus::Completed),
        "cancelled" => Ok(DomainAppointmentStatus::Cancelled),
        "missed" => Ok(DomainAppointmentStatus::Missed),
        other => {
            tracing::error!(status = %other, "invalid appointment status in clinic.appointment");
            Err(DomainError::internal("Dữ liệu lịch hẹn không hợp lệ."))
        }
    }
}

async fn owner_name_tx<'e, E>(
    executor: E,
    clinic_id: Uuid,
    user_id: Option<Uuid>,
) -> DomainResult<Option<String>>
where
    E: PgExecutor<'e>,
{
    let Some(uid) = user_id else {
        return Ok(None);
    };
    sqlx::query_scalar(
        "SELECT display_name FROM clinic.user_account WHERE id = $1 AND clinic_id = $2",
    )
    .bind(uid)
    .bind(clinic_id)
    .fetch_optional(executor)
    .await
    .map_err(map_db_err)
}

async fn load_task_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    task_id: Uuid,
) -> DomainResult<TaskWithMetaRow> {
    let mut qb: QueryBuilder<'_, Postgres> = QueryBuilder::new(
        "SELECT \
            t.id, t.patient_id, t.rule_key, t.task_key, t.reason, t.priority, t.status, \
            t.owner_user_id, t.due_at, t.created_at, t.suggested_action, t.source_event_id, \
            t.related_appointment_id, t.resolution, t.resolved_at, t.version, \
            p.code AS patient_code, owner.display_name AS owner_name \
         FROM clinic.crm_task t \
         JOIN clinic.patient p ON p.id = t.patient_id AND p.clinic_id = t.clinic_id \
         LEFT JOIN clinic.user_account owner \
           ON owner.id = t.owner_user_id AND owner.clinic_id = t.clinic_id \
         WHERE t.id = ",
    );
    qb.push_bind(task_id);
    qb.push(" AND t.clinic_id = ");
    qb.push_bind(ctx.clinic_id);
    push_doctor_task_condition(&mut qb, ctx, "t");

    let row: Option<TaskWithMetaRow> = qb
        .build_query_as()
        .fetch_optional(&mut **tx)
        .await
        .map_err(map_db_err)?;

    row.ok_or_else(|| not_found("việc CSKH"))
}

// ------------------------------------------------------------------------- inline transactional booking

async fn acquire_booking_locks_tx(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
    patient_id: Uuid,
    doctor_id: Option<Uuid>,
    room_id: Option<Uuid>,
) -> DomainResult<()> {
    let mut keys: Vec<String> = Vec::with_capacity(3);
    keys.push(format!("appt:{clinic_id}:patient:{patient_id}"));
    if let Some(did) = doctor_id {
        keys.push(format!("appt:{clinic_id}:doctor:{did}"));
    }
    if let Some(rid) = room_id {
        keys.push(format!("appt:{clinic_id}:room:{rid}"));
    }
    keys.sort();
    keys.dedup();
    for key in &keys {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(key)
            .execute(&mut **tx)
            .await
            .map_err(map_db_err)?;
    }
    Ok(())
}

async fn check_doctor_tx(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
    doctor_id: Option<Uuid>,
) -> DomainResult<()> {
    let Some(did) = doctor_id else {
        return Ok(());
    };
    let ok: Option<Uuid> = sqlx::query_scalar(
        r#"
        SELECT id
        FROM clinic.user_account
        WHERE id = $1
          AND clinic_id = $2
          AND active IS TRUE
          AND role = ANY($3)
        "#,
    )
    .bind(did)
    .bind(clinic_id)
    .bind(DOCTOR_ROLES)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    if ok.is_none() {
        return Err(DomainError::validation_failed("Bác sĩ không hợp lệ."));
    }
    Ok(())
}

async fn check_room_tx(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
    room_id: Option<Uuid>,
    starts_at: crm_contracts::common::VnDatetime,
    duration_min: i64,
) -> DomainResult<()> {
    let Some(rid) = room_id else {
        return Ok(());
    };

    let active: Option<bool> = sqlx::query_scalar(
        "SELECT active FROM clinic.room WHERE id = $1 AND clinic_id = $2",
    )
    .bind(rid)
    .bind(clinic_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    match active {
        None => return Err(DomainError::validation_failed("Hãy chọn một phòng hợp lệ.")),
        Some(false) => return Err(DomainError::validation_failed("Phòng đang tạm ngưng.")),
        Some(true) => {}
    }

    let local_day = to_vn(starts_at).date_naive();
    let block_rows: Vec<RoomBlockDbRow> = sqlx::query_as(
        r#"
        SELECT day, starts_at, ends_at, reason
        FROM clinic.room_block
        WHERE clinic_id = $1
          AND room_id = $2
          AND day = $3
        "#,
    )
    .bind(clinic_id)
    .bind(rid)
    .bind(local_day)
    .fetch_all(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let blocks: Vec<BlockWindow> = block_rows
        .into_iter()
        .map(|b| BlockWindow {
            day: b.day,
            start: b.starts_at,
            end: b.ends_at,
            reason: b.reason,
        })
        .collect();
    if let Some(blocked) = find_block(starts_at, duration_min, &blocks) {
        return Err(map_pure_domain_err(block_error(blocked)));
    }

    let start_utc = starts_at.with_timezone(&Utc);
    let end_utc = start_utc + Duration::minutes(duration_min);
    let window_start = start_utc - Duration::minutes(MAX_DURATION_MIN);

    let held_rows: Vec<RoomApptDbRow> = sqlx::query_as(
        r#"
        SELECT id, starts_at, duration_min, status
        FROM clinic.appointment
        WHERE clinic_id = $1
          AND room_id = $2
          AND NOT (status = ANY($3))
          AND starts_at < $4
          AND starts_at > $5
        "#,
    )
    .bind(clinic_id)
    .bind(rid)
    .bind(&FREE_APPOINTMENT_STATUSES[..])
    .bind(end_utc)
    .bind(window_start)
    .fetch_all(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let mut held_slots = Vec::with_capacity(held_rows.len());
    for row in held_rows {
        held_slots.push(RoomSlot {
            starts_at: to_vn(row.starts_at),
            duration_min: i64::from(row.duration_min),
            appointment_id: Some(row.id),
            status: parse_domain_appt_status(&row.status)?,
        });
    }
    if let Some(busy) = find_room_busy(starts_at, duration_min, &held_slots, None) {
        return Err(map_pure_domain_err(room_busy_error(busy)));
    }
    Ok(())
}

async fn load_conflict_candidates_tx(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
    patient_id: Uuid,
    doctor_id: Option<Uuid>,
    starts_at: crm_contracts::common::VnDatetime,
    duration_min: i64,
) -> DomainResult<Vec<Slot>> {
    let start_utc = starts_at.with_timezone(&Utc);
    let end_utc = start_utc + Duration::minutes(duration_min);
    let window_start = start_utc - Duration::minutes(MAX_DURATION_MIN);

    let rows: Vec<CandidateApptRow> = match doctor_id {
        Some(did) => sqlx::query_as(
            r#"
            SELECT id, patient_id, doctor_id, starts_at, duration_min, status
            FROM clinic.appointment
            WHERE clinic_id = $1
              AND NOT (status = ANY($2))
              AND starts_at < $3
              AND starts_at > $4
              AND (patient_id = $5 OR doctor_id = $6)
            "#,
        )
        .bind(clinic_id)
        .bind(&FREE_APPOINTMENT_STATUSES[..])
        .bind(end_utc)
        .bind(window_start)
        .bind(patient_id)
        .bind(did)
        .fetch_all(&mut **tx)
        .await
        .map_err(map_db_err)?,
        None => sqlx::query_as(
            r#"
            SELECT id, patient_id, doctor_id, starts_at, duration_min, status
            FROM clinic.appointment
            WHERE clinic_id = $1
              AND NOT (status = ANY($2))
              AND starts_at < $3
              AND starts_at > $4
              AND patient_id = $5
            "#,
        )
        .bind(clinic_id)
        .bind(&FREE_APPOINTMENT_STATUSES[..])
        .bind(end_utc)
        .bind(window_start)
        .bind(patient_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(map_db_err)?,
    };

    let mut slots = Vec::with_capacity(rows.len());
    for row in rows {
        slots.push(Slot {
            patient_id: row.patient_id,
            doctor_id: row.doctor_id,
            starts_at: to_vn(row.starts_at),
            duration_min: i64::from(row.duration_min),
            appointment_id: Some(row.id),
            status: parse_domain_appt_status(&row.status)?,
        });
    }
    Ok(slots)
}

/// Book an appointment inside the caller's transaction (`appointments.py::book_in_session`).
///
/// Validates working hours / lunch break, acquires lexicographically ordered PostgreSQL advisory
/// transaction locks (`doctor` / `patient` / `room`), validates room blocks and overlaps, inserts
/// the appointment, writes `appointment.create` audit, and enqueues L3 outbound agent events when
/// `settings.agent_events_enabled()`.
async fn book_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    settings: &Settings,
    ctx: &ActionContext,
    payload: &AppointmentCreate,
) -> DomainResult<(Uuid, usize)> {
    let _patient = load_patient_tx(&mut **tx, ctx.clinic_id, payload.patient_id).await?;
    check_doctor_tx(tx, ctx.clinic_id, payload.doctor_id).await?;

    let duration_min = i64::from(payload.duration_min);
    let now_local = to_vn(now_utc());
    validate_slot(payload.starts_at, duration_min, now_local, false)
        .map_err(map_pure_domain_err)?;

    acquire_booking_locks_tx(
        tx,
        ctx.clinic_id,
        payload.patient_id,
        payload.doctor_id,
        payload.room_id,
    )
    .await?;

    check_room_tx(
        tx,
        ctx.clinic_id,
        payload.room_id,
        payload.starts_at,
        duration_min,
    )
    .await?;

    let existing = load_conflict_candidates_tx(
        tx,
        ctx.clinic_id,
        payload.patient_id,
        payload.doctor_id,
        payload.starts_at,
        duration_min,
    )
    .await?;

    let candidate = Slot {
        patient_id: payload.patient_id,
        doctor_id: payload.doctor_id,
        starts_at: payload.starts_at,
        duration_min,
        appointment_id: None,
        status: DomainAppointmentStatus::Booked,
    };
    if let Some(conflict) = find_conflict(&candidate, &existing) {
        return Err(map_pure_domain_err(conflict_error(&conflict)));
    }

    let starts_at_utc = payload.starts_at.with_timezone(&Utc);
    let booked: BookedApptRow = sqlx::query_as(
        r#"
        INSERT INTO clinic.appointment (
            id, clinic_id, patient_id, doctor_id, room_id, starts_at, duration_min,
            status, note, created_by, version
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 1)
        RETURNING id, version
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(ctx.clinic_id)
    .bind(payload.patient_id)
    .bind(payload.doctor_id)
    .bind(payload.room_id)
    .bind(starts_at_utc)
    .bind(payload.duration_min)
    .bind(WireAppointmentStatus::Booked.as_str())
    .bind(&payload.note)
    .bind(ctx.actor_user_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let mut details = JsonObject::new();
    details.insert("patient_id".to_string(), json!(payload.patient_id.to_string()));
    details.insert("doctor_id".to_string(), uuid_json(payload.doctor_id));
    details.insert("room_id".to_string(), uuid_json(payload.room_id));
    details.insert(
        "starts_at".to_string(),
        json!(to_vn(starts_at_utc).to_rfc3339()),
    );
    let entity_id = booked.id.to_string();
    audit::record(
        tx,
        ctx,
        "appointment.create",
        "appointment",
        Some(&entity_id),
        Some(details),
    )
    .await?;

    let snapshot = AppointmentEventSnapshot {
        id: booked.id,
        patient_id: payload.patient_id,
        starts_at: starts_at_utc,
        duration_min: payload.duration_min,
        status: WireAppointmentStatus::Booked,
        version: booked.version,
    };
    let enqueued = enqueue_appointment_event_tx(tx, settings, ctx, &snapshot).await?;

    Ok((booked.id, enqueued))
}

// ------------------------------------------------------------------------------------------- actions

fn push_task_filters<'a>(
    qb: &mut QueryBuilder<'a, Postgres>,
    ctx: &ActionContext,
    filter: &'a ListTasksFilter,
) {
    qb.push(" WHERE t.clinic_id = ");
    qb.push_bind(ctx.clinic_id);
    push_doctor_task_condition(qb, ctx, "t");

    if let Some(status) = filter.status {
        qb.push(" AND t.status = ");
        qb.push_bind(status.as_str());
    }
    if let Some(rule_key) = filter.rule_key {
        qb.push(" AND t.rule_key = ");
        qb.push_bind(rule_key.as_str());
    }
    if let Some(owner_user_id) = filter.owner_user_id {
        qb.push(" AND t.owner_user_id = ");
        qb.push_bind(owner_user_id);
    }
    if let Some(patient_id) = filter.patient_id {
        qb.push(" AND t.patient_id = ");
        qb.push_bind(patient_id);
    }
    if let Some(due_by) = filter.due_by {
        let next_day = due_by + Duration::days(1);
        let end_of_day = VN_TZ
            .from_local_datetime(&next_day.and_hms_opt(0, 0, 0).expect("valid midnight"))
            .single()
            .expect("+07:00 is unambiguous")
            .with_timezone(&Utc);
        qb.push(" AND t.due_at < ");
        qb.push_bind(end_of_day);
    }
}

/// Paginated CSKH task queue ordered D+1/D+3/D+7 first, then priority, then `due_at`
/// (`Permission::CrmTaskRead`).
pub async fn list_tasks(
    db: &ClinicDb,
    ctx: &ActionContext,
    filter: &ListTasksFilter,
) -> DomainResult<Page<CrmTaskOut>> {
    require(ctx, Permission::CrmTaskRead)?;
    if !(1..=200).contains(&filter.limit) || filter.offset < 0 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }

    let mut tx = db.begin().await?;

    let mut count_qb: QueryBuilder<'_, Postgres> =
        QueryBuilder::new("SELECT COUNT(*) FROM clinic.crm_task t");
    push_task_filters(&mut count_qb, ctx, filter);
    let total: i64 = count_qb
        .build_query_scalar()
        .fetch_one(&mut *tx)
        .await
        .map_err(map_db_err)?;

    let mut list_qb: QueryBuilder<'_, Postgres> = QueryBuilder::new(
        "SELECT \
            t.id, t.patient_id, t.rule_key, t.task_key, t.reason, t.priority, t.status, \
            t.owner_user_id, t.due_at, t.created_at, t.suggested_action, t.source_event_id, \
            t.related_appointment_id, t.resolution, t.resolved_at, t.version, \
            p.code AS patient_code, owner.display_name AS owner_name \
         FROM clinic.crm_task t \
         JOIN clinic.patient p ON p.id = t.patient_id AND p.clinic_id = t.clinic_id \
         LEFT JOIN clinic.user_account owner \
           ON owner.id = t.owner_user_id AND owner.clinic_id = t.clinic_id",
    );
    push_task_filters(&mut list_qb, ctx, filter);
    list_qb.push(
        " ORDER BY \
            CASE WHEN t.rule_key IN ('d1', 'd3', 'd7') THEN 0 ELSE 1 END, \
            CASE t.priority WHEN 'high' THEN 0 WHEN 'normal' THEN 1 ELSE 2 END, \
            t.due_at ASC, \
            t.id ASC \
          LIMIT ",
    );
    list_qb.push_bind(filter.limit);
    list_qb.push(" OFFSET ");
    list_qb.push_bind(filter.offset);

    let rows: Vec<TaskWithMetaRow> = list_qb
        .build_query_as()
        .fetch_all(&mut *tx)
        .await
        .map_err(map_db_err)?;

    tx.commit().await.map_err(map_db_err)?;

    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(task_out(&row.task, row.patient_code, row.owner_name)?);
    }

    Ok(Page::new(items, total, filter.limit, filter.offset))
}

/// Fetch one CSKH task (`Permission::CrmTaskRead`, doctor-scoped to own D+7 tasks).
pub async fn get_task(
    db: &ClinicDb,
    ctx: &ActionContext,
    task_id: Uuid,
) -> DomainResult<CrmTaskOut> {
    require(ctx, Permission::CrmTaskRead)?;

    let mut tx = db.begin().await?;
    let row = load_task_tx(&mut tx, ctx, task_id).await?;
    tx.commit().await.map_err(map_db_err)?;
    task_out(&row.task, row.patient_code, row.owner_name)
}

fn needs_next_action(outcome: CrmOutcome) -> bool {
    matches!(
        outcome,
        CrmOutcome::Unanswered | CrmOutcome::Callback | CrmOutcome::Busy
    )
}

fn validate_resolve_input(payload: &CrmTaskResolve) -> DomainResult<()> {
    let note_len = payload.note.chars().count();
    if note_len == 0 || note_len > 2000 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    if let Some(ref booking) = payload.booking {
        let dur = i64::from(booking.duration_min);
        if !(MIN_DURATION_MIN..=MAX_DURATION_MIN).contains(&dur) {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
        if let Some(ref note) = booking.note {
            if note.chars().count() > 1000 {
                return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
            }
        }
    }
    Ok(())
}

fn validate_resolve_rules(payload: &CrmTaskResolve, stamp: DateTime<Utc>) -> DomainResult<()> {
    if needs_next_action(payload.outcome) && payload.next_action_at.is_none() {
        return Err(DomainError::validation_failed("Cần ngày giờ gọi lại."));
    }
    if let Some(next_at) = payload.next_action_at {
        if next_at.with_timezone(&Utc) <= stamp {
            return Err(DomainError::validation_failed(
                "Bước tiếp theo phải sau thời điểm hiện tại.",
            ));
        }
    }
    if payload.outcome == CrmOutcome::Booked && payload.booking.is_none() {
        return Err(DomainError::validation_failed(
            "Cần lưu lịch hẹn hợp lệ trước khi hoàn tất việc.",
        ));
    }
    if payload.outcome != CrmOutcome::Booked && payload.booking.is_some() {
        return Err(DomainError::validation_failed(
            "Chỉ kết quả 'đồng ý đặt lịch' mới kèm lịch hẹn.",
        ));
    }
    Ok(())
}

/// Resolve or reschedule a CSKH task in a single transaction, optionally booking an appointment
/// when `outcome == booked` (`Permission::CrmTaskResolve`).
pub async fn resolve_task(
    db: &ClinicDb,
    settings: &Settings,
    ctx: &ActionContext,
    task_id: Uuid,
    payload: CrmTaskResolve,
) -> DomainResult<ResolveTaskResult> {
    require(ctx, Permission::CrmTaskResolve)?;
    validate_resolve_input(&payload)?;

    let mut tx = db.begin().await?;
    let loaded = load_task_tx(&mut tx, ctx, task_id).await?;
    let task = loaded.task;
    let patient_code = loaded.patient_code;
    let task_id_str = task.id.to_string();

    if audit::find_replay(&mut tx, ctx, "crm_task.resolve", &task_id_str).await? {
        let owner_name = owner_name_tx(&mut *tx, ctx.clinic_id, task.owner_user_id).await?;
        tx.commit().await.map_err(map_db_err)?;
        let out = task_out(&task, patient_code, owner_name)?;
        return Ok(ResolveTaskResult {
            task: out,
            booked_appointment_id: None,
            enqueued_agent_events: 0,
            replayed: true,
        });
    }

    check_version(task.version, payload.version)?;
    if !OPEN_STATUSES.contains(&task.status.as_str()) {
        return Err(DomainError::invalid_state(
            "Việc đã được xử lý hoặc không còn hợp lệ. Tải lại danh sách.",
        ));
    }

    let stamp = now_utc();
    validate_resolve_rules(&payload, stamp)?;

    let owner = load_assignable_user_tx(
        &mut *tx,
        ctx,
        payload.owner_user_id,
        None,
        Some("Chọn người phụ trách hợp lệ."),
    )
    .await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, task.patient_id).await?;

    let mut appointment_id: Option<Uuid> = None;
    let mut enqueued_agent_events = 0usize;
    if let Some(ref booking) = payload.booking {
        if booking.patient_id != task.patient_id {
            return Err(DomainError::validation_failed(
                "Lịch phải thuộc đúng bệnh nhân của việc CSKH.",
            ));
        }
        if is_doctor_scoped(ctx) && booking.doctor_id != ctx.actor_user_id {
            let mut details = JsonObject::new();
            details.insert("scope".to_string(), json!("doctor"));
            return Err(DomainError::with_details(
                ErrorCode::Forbidden,
                "Bác sĩ chỉ xếp lịch cho chính mình.",
                details,
            ));
        }
        let (booked_id, enqueued) = book_in_tx(&mut tx, settings, ctx, booking).await?;
        appointment_id = Some(booked_id);
        enqueued_agent_events = enqueued;
    }

    let activity_kind = if payload.outcome == CrmOutcome::Complaint {
        "complaint"
    } else {
        "cskh"
    };
    let next_action_utc = payload.next_action_at.map(|dt| dt.with_timezone(&Utc));
    let activity_id = Uuid::new_v4();

    sqlx::query(
        r#"
        INSERT INTO clinic.crm_activity (
            id, clinic_id, patient_id, task_id, kind, channel, outcome, note,
            actor_user_id, occurred_at, next_action_at, related_appointment_id
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
        "#,
    )
    .bind(activity_id)
    .bind(ctx.clinic_id)
    .bind(task.patient_id)
    .bind(task.id)
    .bind(activity_kind)
    .bind(payload.channel.as_str())
    .bind(payload.outcome.as_str())
    .bind(&payload.note)
    .bind(ctx.actor_user_id)
    .bind(stamp)
    .bind(next_action_utc)
    .bind(appointment_id)
    .execute(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let rescheduled = next_action_utc.is_some() && appointment_id.is_none();
    let next_status = if rescheduled {
        TaskStatus::Rescheduled.as_str()
    } else {
        TaskStatus::Resolved.as_str()
    };
    let previous_owner = task.owner_user_id;
    let next_priority = payload
        .priority
        .map(|p| p.as_str())
        .unwrap_or(&task.priority);
    let next_resolved_at = if rescheduled { None } else { Some(stamp) };
    let next_due_at = if rescheduled {
        next_action_utc.unwrap_or(task.due_at)
    } else {
        task.due_at
    };
    let next_related_appointment_id = appointment_id.or(task.related_appointment_id);

    let updated_task: Option<TaskDbRow> = sqlx::query_as(
        r#"
        UPDATE clinic.crm_task
        SET status = $1,
            owner_user_id = $2,
            priority = $3,
            resolution = $4,
            resolved_at = $5,
            due_at = $6,
            related_appointment_id = $7,
            version = version + 1
        WHERE id = $8
          AND clinic_id = $9
          AND version = $10
        RETURNING
            id, patient_id, rule_key, task_key, reason, priority, status,
            owner_user_id, due_at, created_at, suggested_action, source_event_id,
            related_appointment_id, resolution, resolved_at, version
        "#,
    )
    .bind(next_status)
    .bind(owner.id)
    .bind(next_priority)
    .bind(payload.outcome.as_str())
    .bind(next_resolved_at)
    .bind(next_due_at)
    .bind(next_related_appointment_id)
    .bind(task.id)
    .bind(ctx.clinic_id)
    .bind(task.version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let updated_task = updated_task.ok_or_else(version_conflict)?;

    let next_cs_owner_id = if CS_OWNER_ROLES.contains(&owner.role.as_str()) {
        Some(owner.id)
    } else {
        patient.cs_owner_id
    };
    let next_opt_out = if payload.outcome == CrmOutcome::Optout {
        true
    } else {
        patient.marketing_opt_out
    };

    let patient_res = sqlx::query(
        r#"
        UPDATE clinic.patient
        SET last_contact_at = $1,
            latest_outcome = $2,
            next_action_at = $3,
            next_action_type = NULL,
            cs_owner_id = $4,
            marketing_opt_out = $5,
            version = version + 1
        WHERE id = $6
          AND clinic_id = $7
          AND version = $8
        "#,
    )
    .bind(stamp)
    .bind(payload.outcome.as_str())
    .bind(next_action_utc)
    .bind(next_cs_owner_id)
    .bind(next_opt_out)
    .bind(patient.id)
    .bind(ctx.clinic_id)
    .bind(patient.version)
    .execute(&mut *tx)
    .await
    .map_err(map_db_err)?;

    if patient_res.rows_affected() == 0 {
        return Err(version_conflict());
    }

    let mut details = JsonObject::new();
    details.insert("outcome".to_string(), json!(payload.outcome.as_str()));
    details.insert("status".to_string(), json!(updated_task.status));
    details.insert("activity_id".to_string(), json!(activity_id.to_string()));
    details.insert("appointment_id".to_string(), uuid_json(appointment_id));
    details.insert("owner_from".to_string(), uuid_json(previous_owner));
    details.insert("owner_to".to_string(), json!(owner.id.to_string()));

    audit::record(
        &mut tx,
        ctx,
        "crm_task.resolve",
        "crm_task",
        Some(&task_id_str),
        Some(details),
    )
    .await?;

    let out = task_out(&updated_task, patient_code, Some(owner.display_name))?;
    tx.commit().await.map_err(map_db_err)?;

    Ok(ResolveTaskResult {
        task: out,
        booked_appointment_id: appointment_id,
        enqueued_agent_events,
        replayed: false,
    })
}

fn push_activity_filters<'a>(
    qb: &mut QueryBuilder<'a, Postgres>,
    ctx: &ActionContext,
    filter: &'a ListActivitiesFilter,
) {
    qb.push(" WHERE a.clinic_id = ");
    qb.push_bind(ctx.clinic_id);
    push_patient_scope_subquery(qb, ctx, "a.patient_id");

    if let Some(patient_id) = filter.patient_id {
        qb.push(" AND a.patient_id = ");
        qb.push_bind(patient_id);
    }
    if let Some(task_id) = filter.task_id {
        qb.push(" AND a.task_id = ");
        qb.push_bind(task_id);
    }
}

/// Paginated contact activity log ordered newest first (`Permission::CrmTaskRead`).
pub async fn list_activities(
    db: &ClinicDb,
    ctx: &ActionContext,
    filter: &ListActivitiesFilter,
) -> DomainResult<Page<CrmActivityOut>> {
    require(ctx, Permission::CrmTaskRead)?;
    if !(1..=200).contains(&filter.limit) || filter.offset < 0 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }

    let mut tx = db.begin().await?;

    let mut count_qb: QueryBuilder<'_, Postgres> =
        QueryBuilder::new("SELECT COUNT(*) FROM clinic.crm_activity a");
    push_activity_filters(&mut count_qb, ctx, filter);
    let total: i64 = count_qb
        .build_query_scalar()
        .fetch_one(&mut *tx)
        .await
        .map_err(map_db_err)?;

    let mut list_qb: QueryBuilder<'_, Postgres> = QueryBuilder::new(
        "SELECT \
            a.id, a.patient_id, a.task_id, a.kind, a.channel, a.outcome, a.note, \
            a.actor_user_id, a.occurred_at, a.next_action_at, a.related_appointment_id, \
            actor.display_name AS actor_name \
         FROM clinic.crm_activity a \
         LEFT JOIN clinic.user_account actor \
           ON actor.id = a.actor_user_id AND actor.clinic_id = a.clinic_id",
    );
    push_activity_filters(&mut list_qb, ctx, filter);
    list_qb.push(" ORDER BY a.occurred_at DESC, a.id ASC LIMIT ");
    list_qb.push_bind(filter.limit);
    list_qb.push(" OFFSET ");
    list_qb.push_bind(filter.offset);

    let rows: Vec<ActivityWithActorRow> = list_qb
        .build_query_as()
        .fetch_all(&mut *tx)
        .await
        .map_err(map_db_err)?;

    tx.commit().await.map_err(map_db_err)?;

    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(activity_out(&row.activity, row.actor_name)?);
    }

    Ok(Page::new(items, total, filter.limit, filter.offset))
}

/// Add a manual contact log or internal note without closing a task (`Permission::CrmActivityWrite`).
pub async fn create_activity(
    db: &ClinicDb,
    ctx: &ActionContext,
    payload: CrmActivityCreate,
) -> DomainResult<CrmActivityOut> {
    require(ctx, Permission::CrmActivityWrite)?;
    let note_len = payload.note.chars().count();
    if note_len == 0 || note_len > 2000 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }

    let stamp = now_utc();
    let next_action_utc = payload.next_action_at.map(|dt| dt.with_timezone(&Utc));
    if let Some(next_at) = next_action_utc {
        if next_at <= stamp {
            return Err(DomainError::validation_failed(
                "Bước tiếp theo phải sau thời điểm hiện tại.",
            ));
        }
    }

    let mut tx = db.begin().await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, payload.patient_id).await?;
    require_patient_access(&mut *tx, ctx, payload.patient_id).await?;

    if let Some(task_id) = payload.task_id {
        let owns: Option<Uuid> = sqlx::query_scalar(
            r#"
            SELECT id
            FROM clinic.crm_task
            WHERE id = $1
              AND clinic_id = $2
              AND patient_id = $3
            "#,
        )
        .bind(task_id)
        .bind(ctx.clinic_id)
        .bind(payload.patient_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_db_err)?;

        if owns.is_none() {
            return Err(DomainError::validation_failed(
                "Việc CSKH không thuộc bệnh nhân này.",
            ));
        }
    }

    let is_note = payload.channel == CrmChannel::InternalNote;
    let kind = if is_note && payload.outcome.is_none() {
        "note"
    } else {
        "cskh"
    };
    let outcome_str = payload.outcome.map(|o| o.as_str().to_string());

    let inserted: ActivityDbRow = sqlx::query_as(
        r#"
        INSERT INTO clinic.crm_activity (
            id, clinic_id, patient_id, task_id, kind, channel, outcome, note,
            actor_user_id, occurred_at, next_action_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
        RETURNING
            id, patient_id, task_id, kind, channel, outcome, note,
            actor_user_id, occurred_at, next_action_at, related_appointment_id
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(ctx.clinic_id)
    .bind(payload.patient_id)
    .bind(payload.task_id)
    .bind(kind)
    .bind(payload.channel.as_str())
    .bind(&outcome_str)
    .bind(&payload.note)
    .bind(ctx.actor_user_id)
    .bind(stamp)
    .bind(next_action_utc)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_db_err)?;

    if !is_note {
        let next_latest_outcome = outcome_str.as_deref().or(patient.latest_outcome.as_deref());
        let patient_res = sqlx::query(
            r#"
            UPDATE clinic.patient
            SET last_contact_at = $1,
                latest_outcome = $2,
                version = version + 1
            WHERE id = $3
              AND clinic_id = $4
              AND version = $5
            "#,
        )
        .bind(stamp)
        .bind(next_latest_outcome)
        .bind(patient.id)
        .bind(ctx.clinic_id)
        .bind(patient.version)
        .execute(&mut *tx)
        .await
        .map_err(map_db_err)?;

        if patient_res.rows_affected() == 0 {
            return Err(version_conflict());
        }
    }

    let mut details = JsonObject::new();
    details.insert("patient_id".to_string(), json!(payload.patient_id.to_string()));
    details.insert("channel".to_string(), json!(payload.channel.as_str()));
    let entity_id = inserted.id.to_string();
    audit::record(
        &mut tx,
        ctx,
        "crm_activity.create",
        "crm_activity",
        Some(&entity_id),
        Some(details),
    )
    .await?;

    let actor_name = owner_name_tx(&mut *tx, ctx.clinic_id, ctx.actor_user_id).await?;
    let out = activity_out(&inserted, actor_name)?;
    tx.commit().await.map_err(map_db_err)?;

    Ok(out)
}

fn uuid_json(value: Option<Uuid>) -> Value {
    match value {
        Some(id) => Value::String(id.to_string()),
        None => Value::Null,
    }
}
