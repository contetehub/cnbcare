//! Appointment actions: list, schedule board, free-slot search, booking with advisory locks,
//! editing, and reception status transitions.
//!
//! 1:1 Rust port of `pema/clinic/actions/appointments.py`.
//! Reuses `crm_domain::appointments` for pure scheduling/conflict rules, `crm_db_core::audit`
//! for append-only audit & idempotency replay, and `crm_db_core::enqueue_appointment_event_tx`
//! for L3-compliant outbound agent events.

use std::str::FromStr;

use chrono::{DateTime, Duration, NaiveDate, NaiveTime, TimeZone, Utc};
use crm_auth_http::CrmHttpState;
use crm_contracts::appointments::{
    AppointmentCreate, AppointmentOut, AppointmentStatus, AppointmentTransition, AppointmentUpdate,
    FreeSlotOut, ScheduleBlock, ScheduleDoctor, ScheduleItem, ScheduleOut, ScheduleRoom,
    ScheduleView,
};
use crm_contracts::common::{now_vn, to_vn, JsonObject, Page, VnDatetime, VN_TZ};
use crm_contracts::errors::{DomainError, DomainResult, ErrorCode};
use crm_contracts::roles::{ActionContext, Permission};
use crm_contracts::{has_permission, is_doctor_scoped, require, require_any, Settings};
use crm_db_core::audit;
use crm_db_core::{
    check_version, enqueue_appointment_event_tx, map_db_err, map_pure_domain_err, not_found,
    now_utc, version_conflict, AppointmentEventSnapshot, ClinicDb,
};
use crm_domain::appointments::{
    self as rules, AppointmentStatus as DomainStatus, BlockWindow, RoomSlot, Slot,
};
use crm_live::LiveEventType;
use serde_json::json;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, Postgres, Row, Transaction};
use uuid::Uuid;

/// Roles treated as doctors on the schedule and booking validator.
pub const DOCTOR_ROLES: &[&str] = &["doctor", "owner"];

/// Longest allowed appointment duration (minutes), matching `crm_domain::appointments::MAX_DURATION_MIN`.
pub const MAX_DURATION_MIN: i64 = 480;

/// Statuses that no longer hold a slot (`cancelled`, `missed`).
pub const FREE_STATUSES_STR: &[&str] = &["cancelled", "missed"];

/// CRM task statuses that may still be linked to a newly booked appointment.
pub const OPEN_TASK_STATUSES: &[&str] = &["open", "rescheduled"];

/// Maximum rows returned by one schedule board call.
pub const SCHEDULE_LIMIT: i64 = 500;

/// Slot search step in minutes.
pub const SLOT_STEP_MIN: i64 = 15;

const MAX_NOTE_LEN: usize = 1000;
const MAX_REASON_LEN: usize = 500;

const CONFIRM_FROM: &[AppointmentStatus] = &[AppointmentStatus::Booked];
const CHECK_IN_FROM: &[AppointmentStatus] =
    &[AppointmentStatus::Booked, AppointmentStatus::Confirmed];
const START_FROM: &[AppointmentStatus] = &[AppointmentStatus::Arrived];
const COMPLETE_FROM: &[AppointmentStatus] = &[AppointmentStatus::InProgress];
const MISS_FROM: &[AppointmentStatus] = &[AppointmentStatus::Booked, AppointmentStatus::Confirmed];
const CANCEL_FROM: &[AppointmentStatus] = &[
    AppointmentStatus::Booked,
    AppointmentStatus::Confirmed,
    AppointmentStatus::Arrived,
];
const EDIT_FROM: &[AppointmentStatus] = &[AppointmentStatus::Booked, AppointmentStatus::Confirmed];

/// Full database row of `clinic.appointment`.
#[derive(Debug, Clone)]
pub struct AppointmentRow {
    pub id: Uuid,
    pub clinic_id: Uuid,
    pub patient_id: Uuid,
    pub doctor_id: Option<Uuid>,
    pub room_id: Option<Uuid>,
    pub starts_at: DateTime<Utc>,
    pub duration_min: i32,
    pub status: String,
    pub note: Option<String>,
    pub cancel_reason: Option<String>,
    pub cancelled_at: Option<DateTime<Utc>>,
    pub missed_at: Option<DateTime<Utc>>,
    pub created_by: Option<Uuid>,
    pub version: i32,
    pub updated_at: DateTime<Utc>,
}

impl<'r> FromRow<'r, PgRow> for AppointmentRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            clinic_id: row.try_get("clinic_id")?,
            patient_id: row.try_get("patient_id")?,
            doctor_id: row.try_get("doctor_id")?,
            room_id: row.try_get("room_id")?,
            starts_at: row.try_get("starts_at")?,
            duration_min: row.try_get("duration_min")?,
            status: row.try_get("status")?,
            note: row.try_get("note")?,
            cancel_reason: row.try_get("cancel_reason")?,
            cancelled_at: row.try_get("cancelled_at")?,
            missed_at: row.try_get("missed_at")?,
            created_by: row.try_get("created_by")?,
            version: row.try_get("version")?,
            updated_at: row.try_get("updated_at")?,
        })
    }
}

impl AppointmentRow {
    pub fn status_enum(&self) -> DomainResult<AppointmentStatus> {
        parse_contract_status(&self.status)
    }

    pub fn to_out(&self, patient_code: String) -> DomainResult<AppointmentOut> {
        Ok(AppointmentOut {
            id: self.id,
            patient_id: self.patient_id,
            patient_code,
            doctor_id: self.doctor_id,
            room_id: self.room_id,
            starts_at: to_vn(self.starts_at),
            duration_min: self.duration_min,
            status: self.status_enum()?,
            note: self.note.clone(),
            cancel_reason: self.cancel_reason.clone(),
            cancelled_at: self.cancelled_at.map(to_vn),
            missed_at: self.missed_at.map(to_vn),
            created_by: self.created_by,
            version: self.version,
        })
    }

    pub fn to_event_snapshot(&self) -> DomainResult<AppointmentEventSnapshot> {
        Ok(AppointmentEventSnapshot {
            id: self.id,
            patient_id: self.patient_id,
            starts_at: self.starts_at,
            duration_min: self.duration_min,
            status: self.status_enum()?,
            version: self.version,
        })
    }
}

struct AppointmentWithCodeRow {
    appt: AppointmentRow,
    patient_code: String,
}

impl<'r> FromRow<'r, PgRow> for AppointmentWithCodeRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            appt: AppointmentRow::from_row(row)?,
            patient_code: row.try_get("patient_code")?,
        })
    }
}

struct ScheduleJoinedRow {
    appt: AppointmentRow,
    patient_code: String,
    patient_name: String,
    doctor_name: Option<String>,
    room_name: Option<String>,
    created_by_name: Option<String>,
}

impl<'r> FromRow<'r, PgRow> for ScheduleJoinedRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            appt: AppointmentRow::from_row(row)?,
            patient_code: row.try_get("patient_code")?,
            patient_name: row.try_get("patient_name")?,
            doctor_name: row.try_get("doctor_name")?,
            room_name: row.try_get("room_name")?,
            created_by_name: row.try_get("created_by_name")?,
        })
    }
}

struct CandidateSlotRow {
    id: Uuid,
    patient_id: Uuid,
    doctor_id: Option<Uuid>,
    starts_at: DateTime<Utc>,
    duration_min: i32,
    status: String,
}

impl<'r> FromRow<'r, PgRow> for CandidateSlotRow {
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
    id: Uuid,
    room_id: Uuid,
    day: NaiveDate,
    starts_at: NaiveTime,
    ends_at: NaiveTime,
    reason: String,
    created_by: Option<Uuid>,
}

impl<'r> FromRow<'r, PgRow> for RoomBlockDbRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            room_id: row.try_get("room_id")?,
            day: row.try_get("day")?,
            starts_at: row.try_get("starts_at")?,
            ends_at: row.try_get("ends_at")?,
            reason: row.try_get("reason")?,
            created_by: row.try_get("created_by")?,
        })
    }
}

struct RoomHeldRow {
    id: Uuid,
    starts_at: DateTime<Utc>,
    duration_min: i32,
    status: String,
}

impl<'r> FromRow<'r, PgRow> for RoomHeldRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            starts_at: row.try_get("starts_at")?,
            duration_min: row.try_get("duration_min")?,
            status: row.try_get("status")?,
        })
    }
}

struct RoomRow {
    id: Uuid,
    name: String,
    capacity: i32,
    active: bool,
    version: i32,
}

impl<'r> FromRow<'r, PgRow> for RoomRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            capacity: row.try_get("capacity")?,
            active: row.try_get("active")?,
            version: row.try_get("version")?,
        })
    }
}

struct DoctorRow {
    id: Uuid,
    display_name: String,
}

impl<'r> FromRow<'r, PgRow> for DoctorRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            display_name: row.try_get("display_name")?,
        })
    }
}

struct CrmTaskLinkRow {
    id: Uuid,
    patient_id: Uuid,
    status: String,
    version: i32,
}

impl<'r> FromRow<'r, PgRow> for CrmTaskLinkRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            patient_id: row.try_get("patient_id")?,
            status: row.try_get("status")?,
            version: row.try_get("version")?,
        })
    }
}

fn parse_contract_status(raw: &str) -> DomainResult<AppointmentStatus> {
    AppointmentStatus::from_str(raw).map_err(|_| {
        tracing::error!(status = %raw, "invalid appointment status stored in clinic.appointment");
        DomainError::internal("Dữ liệu lịch hẹn không hợp lệ.")
    })
}

fn to_domain_status(status: AppointmentStatus) -> DomainStatus {
    match status {
        AppointmentStatus::Booked => DomainStatus::Booked,
        AppointmentStatus::Confirmed => DomainStatus::Confirmed,
        AppointmentStatus::Arrived => DomainStatus::Arrived,
        AppointmentStatus::InProgress => DomainStatus::InProgress,
        AppointmentStatus::Completed => DomainStatus::Completed,
        AppointmentStatus::Cancelled => DomainStatus::Cancelled,
        AppointmentStatus::Missed => DomainStatus::Missed,
    }
}

fn parse_domain_status(raw: &str) -> DomainResult<DomainStatus> {
    Ok(to_domain_status(parse_contract_status(raw)?))
}

fn combine_vn(day: NaiveDate, clock: NaiveTime) -> VnDatetime {
    VN_TZ
        .from_local_datetime(&day.and_time(clock))
        .single()
        .expect("fixed +07:00 offset has no DST ambiguity")
}

fn day_start_vn(day: NaiveDate) -> VnDatetime {
    combine_vn(
        day,
        NaiveTime::from_hms_opt(0, 0, 0).expect("00:00:00 is a valid NaiveTime"),
    )
}

fn clean_optional_text(raw: Option<&str>, max_chars: usize) -> DomainResult<Option<String>> {
    match raw {
        None => Ok(None),
        Some(text) => {
            let trimmed = text.trim();
            if trimmed.chars().count() > max_chars {
                return Err(DomainError::validation_failed(
                    "Dữ liệu gửi lên không hợp lệ.",
                ));
            }
            Ok(Some(trimmed.to_string()))
        }
    }
}

/// Emit live SSE refresh and wake background CRM rules and outbound agent-event workers after
/// a transaction commits. Never raises.
pub fn announce(
    state: &CrmHttpState,
    appointment_id: Uuid,
    _patient_id: Uuid,
    _kind: &str,
    _status: AppointmentStatus,
) {
    state
        .live
        .publisher
        .emit(LiveEventType::AppointmentsChanged, Some(appointment_id));
    state.wake_appointments();
    if state.settings.agent_events_enabled() {
        state.wake_agent_events();
    }
}

/// Doctors may only act on their own appointments (`scope: "doctor"`).
pub fn own_only(ctx: &ActionContext, doctor_id: Option<Uuid>) -> DomainResult<()> {
    if is_doctor_scoped(ctx) && doctor_id != ctx.actor_user_id {
        let mut details = JsonObject::new();
        details.insert("scope".to_string(), json!("doctor"));
        return Err(DomainError::with_details(
            ErrorCode::Forbidden,
            "Bác sĩ chỉ thao tác trên lịch của chính mình.",
            details,
        ));
    }
    Ok(())
}

/// Acquire PostgreSQL transaction-scoped advisory locks in lexicographical order
/// (`appt:<clinic_id>:doctor:...`, `patient:...`, `room:...`) to prevent double-booking races
/// without deadlocking.
pub async fn acquire_booking_locks_tx(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
    patient_id: Uuid,
    doctor_id: Option<Uuid>,
    room_id: Option<Uuid>,
) -> DomainResult<()> {
    let mut keys = Vec::with_capacity(3);
    keys.push(format!("appt:{clinic_id}:patient:{patient_id}"));
    if let Some(doc_id) = doctor_id {
        keys.push(format!("appt:{clinic_id}:doctor:{doc_id}"));
    }
    if let Some(rm_id) = room_id {
        keys.push(format!("appt:{clinic_id}:room:{rm_id}"));
    }
    keys.sort();
    keys.dedup();

    for key in keys {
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
    ctx: &ActionContext,
    doctor_id: Option<Uuid>,
) -> DomainResult<()> {
    let Some(doc_id) = doctor_id else {
        return Ok(());
    };
    let found: Option<Uuid> = sqlx::query_scalar(
        r#"
        SELECT id
        FROM clinic.user_account
        WHERE id = $1
          AND clinic_id = $2
          AND active IS TRUE
          AND role = ANY($3)
        "#,
    )
    .bind(doc_id)
    .bind(ctx.clinic_id)
    .bind(DOCTOR_ROLES)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    if found.is_none() {
        return Err(DomainError::validation_failed("Bác sĩ không hợp lệ."));
    }
    Ok(())
}

async fn check_room_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    room_id: Option<Uuid>,
    starts_at: VnDatetime,
    duration_min: i32,
    exclude: Option<Uuid>,
) -> DomainResult<()> {
    let Some(rm_id) = room_id else {
        return Ok(());
    };

    let active: Option<bool> = sqlx::query_scalar(
        r#"
        SELECT active
        FROM clinic.room
        WHERE id = $1
          AND clinic_id = $2
        "#,
    )
    .bind(rm_id)
    .bind(ctx.clinic_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let Some(is_active) = active else {
        return Err(DomainError::validation_failed(
            "Hãy chọn một phòng hợp lệ.",
        ));
    };
    if !is_active {
        return Err(DomainError::validation_failed("Phòng đang tạm ngưng."));
    }

    let local_day = to_vn(starts_at).date_naive();
    let block_rows: Vec<RoomBlockDbRow> = sqlx::query_as(
        r#"
        SELECT id, room_id, day, starts_at, ends_at, reason, created_by
        FROM clinic.room_block
        WHERE clinic_id = $1
          AND room_id = $2
          AND day = $3
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(rm_id)
    .bind(local_day)
    .fetch_all(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let block_windows: Vec<BlockWindow> = block_rows
        .into_iter()
        .map(|b| BlockWindow {
            day: b.day,
            start: b.starts_at,
            end: b.ends_at,
            reason: b.reason,
        })
        .collect();

    if let Some(blocked) = rules::find_block(starts_at, i64::from(duration_min), &block_windows) {
        return Err(map_pure_domain_err(rules::block_error(blocked)));
    }

    let start_utc = starts_at.with_timezone(&Utc);
    let end_utc = start_utc + Duration::minutes(i64::from(duration_min));
    let lookback_utc = start_utc - Duration::minutes(MAX_DURATION_MIN);

    let held_rows: Vec<RoomHeldRow> = sqlx::query_as(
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
    .bind(ctx.clinic_id)
    .bind(rm_id)
    .bind(FREE_STATUSES_STR)
    .bind(end_utc)
    .bind(lookback_utc)
    .fetch_all(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let mut room_slots = Vec::with_capacity(held_rows.len());
    for row in held_rows {
        room_slots.push(RoomSlot {
            starts_at: to_vn(row.starts_at),
            duration_min: i64::from(row.duration_min),
            appointment_id: Some(row.id),
            status: parse_domain_status(&row.status)?,
        });
    }

    if let Some(busy) =
        rules::find_room_busy(starts_at, i64::from(duration_min), &room_slots, exclude)
    {
        return Err(map_pure_domain_err(rules::room_busy_error(busy)));
    }

    Ok(())
}

async fn load_candidates_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    patient_id: Uuid,
    doctor_id: Option<Uuid>,
    starts_at: VnDatetime,
    duration_min: i32,
) -> DomainResult<Vec<Slot>> {
    let start_utc = starts_at.with_timezone(&Utc);
    let end_utc = start_utc + Duration::minutes(i64::from(duration_min));
    let lookback_utc = start_utc - Duration::minutes(MAX_DURATION_MIN);

    let rows: Vec<CandidateSlotRow> = sqlx::query_as(
        r#"
        SELECT id, patient_id, doctor_id, starts_at, duration_min, status
        FROM clinic.appointment
        WHERE clinic_id = $1
          AND NOT (status = ANY($2))
          AND starts_at < $3
          AND starts_at > $4
          AND (patient_id = $5 OR ($6::uuid IS NOT NULL AND doctor_id = $6))
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(FREE_STATUSES_STR)
    .bind(end_utc)
    .bind(lookback_utc)
    .bind(patient_id)
    .bind(doctor_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let mut slots = Vec::with_capacity(rows.len());
    for row in rows {
        slots.push(Slot {
            patient_id: row.patient_id,
            doctor_id: row.doctor_id,
            starts_at: to_vn(row.starts_at),
            duration_min: i64::from(row.duration_min),
            appointment_id: Some(row.id),
            status: parse_domain_status(&row.status)?,
        });
    }
    Ok(slots)
}

async fn patient_code_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    patient_id: Uuid,
) -> DomainResult<String> {
    let code: Option<String> = sqlx::query_scalar(
        r#"
        SELECT code
        FROM clinic.patient
        WHERE id = $1
          AND clinic_id = $2
        "#,
    )
    .bind(patient_id)
    .bind(ctx.clinic_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    code.ok_or_else(|| not_found("bệnh nhân"))
}

async fn load_appointment_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    appointment_id: Uuid,
) -> DomainResult<(AppointmentRow, String)> {
    let row: Option<AppointmentWithCodeRow> = sqlx::query_as(
        r#"
        SELECT
            a.id, a.clinic_id, a.patient_id, a.doctor_id, a.room_id, a.starts_at,
            a.duration_min, a.status, a.note, a.cancel_reason, a.cancelled_at,
            a.missed_at, a.created_by, a.version, a.updated_at,
            p.code AS patient_code
        FROM clinic.appointment a
        JOIN clinic.patient p
          ON p.id = a.patient_id AND p.clinic_id = a.clinic_id
        WHERE a.id = $1
          AND a.clinic_id = $2
        "#,
    )
    .bind(appointment_id)
    .bind(ctx.clinic_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    match row {
        Some(found) => Ok((found.appt, found.patient_code)),
        None => Err(not_found("lịch hẹn")),
    }
}

/// The single schedule validator shared by desk booking, editing, CRM task booking, and the
/// agent gateway: working hours, lunch break, past-date/future check, advisory locks, room
/// availability/blocks, and patient/doctor double-booking checks.
#[allow(clippy::too_many_arguments)]
pub async fn validate_and_check_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    patient_id: Uuid,
    doctor_id: Option<Uuid>,
    starts_at: VnDatetime,
    duration_min: i32,
    exclude: Option<Uuid>,
    require_future: bool,
    room_id: Option<Uuid>,
) -> DomainResult<()> {
    rules::validate_slot(starts_at, i64::from(duration_min), now_vn(), require_future)
        .map_err(map_pure_domain_err)?;

    acquire_booking_locks_tx(tx, ctx.clinic_id, patient_id, doctor_id, room_id).await?;
    check_room_tx(tx, ctx, room_id, starts_at, duration_min, exclude).await?;

    let existing =
        load_candidates_tx(tx, ctx, patient_id, doctor_id, starts_at, duration_min).await?;
    let candidate = Slot {
        patient_id,
        doctor_id,
        starts_at,
        duration_min: i64::from(duration_min),
        appointment_id: exclude,
        status: DomainStatus::Booked,
    };
    if let Some(conflict) = rules::find_conflict(&candidate, &existing) {
        return Err(map_pure_domain_err(rules::conflict_error(&conflict)));
    }
    Ok(())
}

/// Create an appointment inside the caller's transaction, recording both `clinic.audit_log` and
/// (when enabled per L3) `clinic.agent_event`. Reused by `create_appointment` and
/// `crm-feat-agent-gateway`.
pub async fn book_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    settings: &Settings,
    ctx: &ActionContext,
    payload: &AppointmentCreate,
) -> DomainResult<(AppointmentRow, String)> {
    let note = clean_optional_text(payload.note.as_deref(), MAX_NOTE_LEN)?;
    let patient_code = patient_code_tx(tx, ctx, payload.patient_id).await?;
    check_doctor_tx(tx, ctx, payload.doctor_id).await?;
    validate_and_check_tx(
        tx,
        ctx,
        payload.patient_id,
        payload.doctor_id,
        payload.starts_at,
        payload.duration_min,
        None,
        false,
        payload.room_id,
    )
    .await?;

    let row: AppointmentRow = sqlx::query_as(
        r#"
        INSERT INTO clinic.appointment (
            clinic_id, patient_id, doctor_id, room_id, starts_at, duration_min, status, note, created_by
        )
        VALUES ($1, $2, $3, $4, $5, $6, 'booked', $7, $8)
        RETURNING
            id, clinic_id, patient_id, doctor_id, room_id, starts_at, duration_min,
            status, note, cancel_reason, cancelled_at, missed_at, created_by, version, updated_at
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(payload.patient_id)
    .bind(payload.doctor_id)
    .bind(payload.room_id)
    .bind(payload.starts_at.with_timezone(&Utc))
    .bind(payload.duration_min)
    .bind(note)
    .bind(ctx.actor_user_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let mut details = JsonObject::new();
    details.insert("patient_id".to_string(), json!(row.patient_id.to_string()));
    details.insert(
        "doctor_id".to_string(),
        match row.doctor_id {
            Some(id) => json!(id.to_string()),
            None => serde_json::Value::Null,
        },
    );
    details.insert(
        "room_id".to_string(),
        match row.room_id {
            Some(id) => json!(id.to_string()),
            None => serde_json::Value::Null,
        },
    );
    details.insert(
        "starts_at".to_string(),
        json!(to_vn(row.starts_at).to_rfc3339()),
    );

    audit::record(
        tx,
        ctx,
        "appointment.create",
        "appointment",
        Some(&row.id.to_string()),
        Some(details),
    )
    .await?;

    let snapshot = row.to_event_snapshot()?;
    enqueue_appointment_event_tx(tx, settings, ctx, &snapshot).await?;

    Ok((row, patient_code))
}

/// Filter parameters for [`list_appointments`].
#[derive(Debug, Clone)]
pub struct ListAppointmentsFilter {
    pub starts_from: Option<VnDatetime>,
    pub starts_to: Option<VnDatetime>,
    pub patient_id: Option<Uuid>,
    pub doctor_id: Option<Uuid>,
    pub status: Option<AppointmentStatus>,
    pub limit: i64,
    pub offset: i64,
}

impl Default for ListAppointmentsFilter {
    fn default() -> Self {
        Self {
            starts_from: None,
            starts_to: None,
            patient_id: None,
            doctor_id: None,
            status: None,
            limit: 50,
            offset: 0,
        }
    }
}

/// List appointments with optional time window, patient, doctor, and status filters.
pub async fn list_appointments(
    state: &CrmHttpState,
    ctx: &ActionContext,
    filter: &ListAppointmentsFilter,
) -> DomainResult<Page<AppointmentOut>> {
    require(ctx, Permission::AppointmentRead)?;
    if !(1..=200).contains(&filter.limit) || filter.offset < 0 {
        return Err(DomainError::validation_failed(
            "Dữ liệu gửi lên không hợp lệ.",
        ));
    }

    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut tx = db.begin().await?;

    let starts_from_utc = filter.starts_from.map(|dt| dt.with_timezone(&Utc));
    let starts_to_utc = filter.starts_to.map(|dt| dt.with_timezone(&Utc));
    let status_str = filter.status.map(AppointmentStatus::as_str);

    let total: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM clinic.appointment
        WHERE clinic_id = $1
          AND ($2::timestamptz IS NULL OR starts_at >= $2)
          AND ($3::timestamptz IS NULL OR starts_at < $3)
          AND ($4::uuid IS NULL OR patient_id = $4)
          AND ($5::uuid IS NULL OR doctor_id = $5)
          AND ($6::text IS NULL OR status = $6)
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(starts_from_utc)
    .bind(starts_to_utc)
    .bind(filter.patient_id)
    .bind(filter.doctor_id)
    .bind(status_str)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let rows: Vec<AppointmentWithCodeRow> = sqlx::query_as(
        r#"
        SELECT
            a.id, a.clinic_id, a.patient_id, a.doctor_id, a.room_id, a.starts_at,
            a.duration_min, a.status, a.note, a.cancel_reason, a.cancelled_at,
            a.missed_at, a.created_by, a.version, a.updated_at,
            p.code AS patient_code
        FROM clinic.appointment a
        JOIN clinic.patient p
          ON p.id = a.patient_id AND p.clinic_id = a.clinic_id
        WHERE a.clinic_id = $1
          AND ($2::timestamptz IS NULL OR a.starts_at >= $2)
          AND ($3::timestamptz IS NULL OR a.starts_at < $3)
          AND ($4::uuid IS NULL OR a.patient_id = $4)
          AND ($5::uuid IS NULL OR a.doctor_id = $5)
          AND ($6::text IS NULL OR a.status = $6)
        ORDER BY a.starts_at ASC, a.id ASC
        LIMIT $7 OFFSET $8
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(starts_from_utc)
    .bind(starts_to_utc)
    .bind(filter.patient_id)
    .bind(filter.doctor_id)
    .bind(status_str)
    .bind(filter.limit)
    .bind(filter.offset)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    tx.commit().await.map_err(map_db_err)?;

    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(row.appt.to_out(row.patient_code)?);
    }

    Ok(Page::new(items, total, filter.limit, filter.offset))
}

/// Fetch a single appointment by id.
pub async fn get_appointment(
    state: &CrmHttpState,
    ctx: &ActionContext,
    appointment_id: Uuid,
) -> DomainResult<AppointmentOut> {
    require(ctx, Permission::AppointmentRead)?;
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut tx = db.begin().await?;
    let (row, code) = load_appointment_tx(&mut tx, ctx, appointment_id).await?;
    tx.commit().await.map_err(map_db_err)?;
    row.to_out(code)
}

/// Book a new appointment (optionally linked to an open/rescheduled CRM task).
pub async fn create_appointment(
    state: &CrmHttpState,
    ctx: &ActionContext,
    payload: AppointmentCreate,
) -> DomainResult<AppointmentOut> {
    if payload.crm_task_id.is_some() {
        require_any(
            ctx,
            &[Permission::AppointmentWrite, Permission::CrmTaskResolve],
        )?;
    } else {
        require(ctx, Permission::AppointmentWrite)?;
    }
    if is_doctor_scoped(ctx) {
        own_only(ctx, payload.doctor_id)?;
    }

    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut tx = db.begin().await?;

    let linked_task: Option<CrmTaskLinkRow> = if let Some(task_id) = payload.crm_task_id {
        let task: Option<CrmTaskLinkRow> = sqlx::query_as(
            r#"
            SELECT id, patient_id, status, version
            FROM clinic.crm_task
            WHERE id = $1
              AND clinic_id = $2
            "#,
        )
        .bind(task_id)
        .bind(ctx.clinic_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_db_err)?;

        let Some(task) = task else {
            return Err(not_found("việc CSKH"));
        };
        if !OPEN_TASK_STATUSES.contains(&task.status.as_str()) {
            return Err(DomainError::invalid_state(
                "Việc đã được xử lý hoặc không còn hợp lệ. Tải lại danh sách.",
            ));
        }
        if task.patient_id != payload.patient_id {
            return Err(DomainError::validation_failed(
                "Lịch phải thuộc đúng bệnh nhân của việc CSKH.",
            ));
        }
        Some(task)
    } else {
        None
    };

    let (row, code) = book_in_tx(&mut tx, &state.settings, ctx, &payload).await?;

    let linked_task_id = if let Some(task) = linked_task {
        let res = sqlx::query(
            r#"
            UPDATE clinic.crm_task
            SET related_appointment_id = $1,
                version = version + 1
            WHERE id = $2
              AND clinic_id = $3
              AND version = $4
            "#,
        )
        .bind(row.id)
        .bind(task.id)
        .bind(ctx.clinic_id)
        .bind(task.version)
        .execute(&mut *tx)
        .await
        .map_err(map_db_err)?;

        if res.rows_affected() == 0 {
            return Err(version_conflict());
        }

        let mut details = JsonObject::new();
        details.insert("appointment_id".to_string(), json!(row.id.to_string()));
        audit::record(
            &mut tx,
            ctx,
            "crm_task.link_appointment",
            "crm_task",
            Some(&task.id.to_string()),
            Some(details),
        )
        .await?;

        Some(task.id)
    } else {
        None
    };

    let created = row.to_out(code)?;
    tx.commit().await.map_err(map_db_err)?;

    announce(state, created.id, created.patient_id, "create", created.status);
    if let Some(tid) = linked_task_id {
        state
            .live
            .publisher
            .emit(LiveEventType::TasksChanged, Some(tid));
    }

    Ok(created)
}

/// Reschedule or edit a `booked`/`confirmed` appointment with optimistic locking on `version`.
pub async fn update_appointment(
    state: &CrmHttpState,
    ctx: &ActionContext,
    appointment_id: Uuid,
    payload: AppointmentUpdate,
) -> DomainResult<AppointmentOut> {
    require(ctx, Permission::AppointmentWrite)?;

    if let Some(duration) = payload.duration_min {
        if !(5..=480).contains(&duration) {
            return Err(DomainError::validation_failed(
                "Dữ liệu gửi lên không hợp lệ.",
            ));
        }
    }
    let cleaned_note = match &payload.note {
        None => None,
        Some(None) => Some(None),
        Some(Some(raw)) => Some(clean_optional_text(Some(raw.as_str()), MAX_NOTE_LEN)?),
    };

    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut tx = db.begin().await?;

    let (row, code) = load_appointment_tx(&mut tx, ctx, appointment_id).await?;
    own_only(ctx, row.doctor_id)?;
    check_version(row.version, payload.version)?;

    let current_status = row.status_enum()?;
    if !EDIT_FROM.contains(&current_status) {
        return Err(DomainError::invalid_state(
            "Lịch đã bắt đầu, hoàn tất, hủy hoặc vắng; hãy tạo lịch mới.",
        ));
    }

    let doctor_sent = payload.doctor_id.is_some();
    let room_sent = payload.room_id.is_some();
    let starts_sent = payload.starts_at.is_some();
    let duration_sent = payload.duration_min.is_some();
    let note_sent = cleaned_note.is_some();

    let doctor_id = match payload.doctor_id {
        Some(val) => val,
        None => row.doctor_id,
    };
    let room_id = match payload.room_id {
        Some(val) => val,
        None => row.room_id,
    };
    let starts_at = payload.starts_at.unwrap_or_else(|| to_vn(row.starts_at));
    let duration_min = payload.duration_min.unwrap_or(row.duration_min);
    let note = match cleaned_note {
        Some(val) => val,
        None => row.note.clone(),
    };

    if doctor_sent {
        own_only(ctx, doctor_id)?;
        check_doctor_tx(&mut tx, ctx, doctor_id).await?;
    }

    let mut changed: Vec<&'static str> = Vec::with_capacity(5);
    if doctor_sent {
        changed.push("doctor_id");
    }
    if room_sent {
        changed.push("room_id");
    }
    if starts_sent {
        changed.push("starts_at");
    }
    if duration_sent {
        changed.push("duration_min");
    }
    if note_sent {
        changed.push("note");
    }

    if doctor_sent || room_sent || starts_sent || duration_sent {
        validate_and_check_tx(
            &mut tx,
            ctx,
            row.patient_id,
            doctor_id,
            starts_at,
            duration_min,
            Some(row.id),
            false,
            room_id,
        )
        .await?;
    }

    let updated_row: Option<AppointmentRow> = sqlx::query_as(
        r#"
        UPDATE clinic.appointment
        SET doctor_id = $1,
            room_id = $2,
            starts_at = $3,
            duration_min = $4,
            note = $5,
            version = version + 1
        WHERE id = $6
          AND clinic_id = $7
          AND version = $8
        RETURNING
            id, clinic_id, patient_id, doctor_id, room_id, starts_at, duration_min,
            status, note, cancel_reason, cancelled_at, missed_at, created_by, version, updated_at
        "#,
    )
    .bind(doctor_id)
    .bind(room_id)
    .bind(starts_at.with_timezone(&Utc))
    .bind(duration_min)
    .bind(note)
    .bind(row.id)
    .bind(ctx.clinic_id)
    .bind(row.version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let updated_row = updated_row.ok_or_else(version_conflict)?;

    let mut details = JsonObject::new();
    details.insert("changed_fields".to_string(), json!(changed));
    audit::record(
        &mut tx,
        ctx,
        "appointment.update",
        "appointment",
        Some(&updated_row.id.to_string()),
        Some(details),
    )
    .await?;

    let snapshot = updated_row.to_event_snapshot()?;
    enqueue_appointment_event_tx(&mut tx, &state.settings, ctx, &snapshot).await?;

    let updated = updated_row.to_out(code)?;
    tx.commit().await.map_err(map_db_err)?;

    announce(state, updated.id, updated.patient_id, "update", updated.status);
    Ok(updated)
}

/// Execute one appointment status transition inside the caller's transaction.
///
/// Returns `(AppointmentOut, did_change)` where `did_change` is `false` when an
/// `Idempotency-Key` replay short-circuits the write.
#[allow(clippy::too_many_arguments)]
pub async fn transition_tx(
    tx: &mut Transaction<'_, Postgres>,
    settings: &Settings,
    ctx: &ActionContext,
    appointment_id: Uuid,
    payload: &AppointmentTransition,
    verb: &str,
    permission: Permission,
    allowed_from: &[AppointmentStatus],
    target: AppointmentStatus,
    reason_required: bool,
) -> DomainResult<(AppointmentOut, bool)> {
    require(ctx, permission)?;
    let cleaned_reason = clean_optional_text(payload.reason.as_deref(), MAX_REASON_LEN)?;

    let action = format!("appointment.{verb}");
    let (row, code) = load_appointment_tx(tx, ctx, appointment_id).await?;
    own_only(ctx, row.doctor_id)?;

    let entity_id = row.id.to_string();
    if audit::find_replay(tx, ctx, &action, &entity_id).await? {
        return Ok((row.to_out(code)?, false));
    }

    check_version(row.version, payload.version)?;

    let current = row.status_enum()?;
    if !allowed_from.contains(&current) {
        return Err(DomainError::invalid_state(
            "Trạng thái lịch hiện tại không cho phép thao tác này.",
        ));
    }

    let reason = cleaned_reason.as_deref().unwrap_or("").trim();
    if reason_required && reason.is_empty() {
        return Err(DomainError::validation_failed(
            "Cần lý do cho thao tác này.",
        ));
    }

    let stamp = now_utc();
    let cancelled_at = if target == AppointmentStatus::Cancelled {
        Some(stamp)
    } else {
        row.cancelled_at
    };
    let cancel_reason = if target == AppointmentStatus::Cancelled {
        Some(reason.to_string())
    } else {
        row.cancel_reason.clone()
    };
    let missed_at = if target == AppointmentStatus::Missed {
        Some(stamp)
    } else {
        row.missed_at
    };

    let updated_row: Option<AppointmentRow> = sqlx::query_as(
        r#"
        UPDATE clinic.appointment
        SET status = $1,
            cancelled_at = $2,
            cancel_reason = $3,
            missed_at = $4,
            version = version + 1
        WHERE id = $5
          AND clinic_id = $6
          AND version = $7
        RETURNING
            id, clinic_id, patient_id, doctor_id, room_id, starts_at, duration_min,
            status, note, cancel_reason, cancelled_at, missed_at, created_by, version, updated_at
        "#,
    )
    .bind(target.as_str())
    .bind(cancelled_at)
    .bind(cancel_reason)
    .bind(missed_at)
    .bind(row.id)
    .bind(ctx.clinic_id)
    .bind(row.version)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let updated_row = updated_row.ok_or_else(version_conflict)?;

    let mut details = JsonObject::new();
    details.insert("from".to_string(), json!(current.as_str()));
    details.insert("to".to_string(), json!(target.as_str()));
    details.insert("has_reason".to_string(), json!(!reason.is_empty()));
    audit::record(
        tx,
        ctx,
        &action,
        "appointment",
        Some(&updated_row.id.to_string()),
        Some(details),
    )
    .await?;

    let snapshot = updated_row.to_event_snapshot()?;
    enqueue_appointment_event_tx(tx, settings, ctx, &snapshot).await?;

    Ok((updated_row.to_out(code)?, true))
}

/// Execute one appointment status transition in its own transaction and announce after commit.
#[allow(clippy::too_many_arguments)]
pub async fn transition(
    state: &CrmHttpState,
    ctx: &ActionContext,
    appointment_id: Uuid,
    payload: &AppointmentTransition,
    verb: &str,
    permission: Permission,
    allowed_from: &[AppointmentStatus],
    target: AppointmentStatus,
    reason_required: bool,
) -> DomainResult<AppointmentOut> {
    require(ctx, permission)?;
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut tx = db.begin().await?;
    let (changed, did_change) = transition_tx(
        &mut tx,
        &state.settings,
        ctx,
        appointment_id,
        payload,
        verb,
        permission,
        allowed_from,
        target,
        reason_required,
    )
    .await?;
    tx.commit().await.map_err(map_db_err)?;

    if did_change {
        announce(state, changed.id, changed.patient_id, verb, target);
    }
    Ok(changed)
}

/// Desk confirmed the visit with the patient (`booked` -> `confirmed`).
pub async fn confirm_appointment(
    state: &CrmHttpState,
    ctx: &ActionContext,
    appointment_id: Uuid,
    payload: AppointmentTransition,
) -> DomainResult<AppointmentOut> {
    transition(
        state,
        ctx,
        appointment_id,
        &payload,
        "confirm",
        Permission::AppointmentWrite,
        CONFIRM_FROM,
        AppointmentStatus::Confirmed,
        false,
    )
    .await
}

/// Patient arrived (`booked`/`confirmed` -> `arrived`).
pub async fn check_in_appointment(
    state: &CrmHttpState,
    ctx: &ActionContext,
    appointment_id: Uuid,
    payload: AppointmentTransition,
) -> DomainResult<AppointmentOut> {
    transition(
        state,
        ctx,
        appointment_id,
        &payload,
        "check_in",
        Permission::AppointmentCheckIn,
        CHECK_IN_FROM,
        AppointmentStatus::Arrived,
        false,
    )
    .await
}

/// Treatment started (`arrived` -> `in_progress`).
pub async fn start_appointment(
    state: &CrmHttpState,
    ctx: &ActionContext,
    appointment_id: Uuid,
    payload: AppointmentTransition,
) -> DomainResult<AppointmentOut> {
    transition(
        state,
        ctx,
        appointment_id,
        &payload,
        "start",
        Permission::AppointmentCheckIn,
        START_FROM,
        AppointmentStatus::InProgress,
        false,
    )
    .await
}

/// Treatment completed (`in_progress` -> `completed`).
pub async fn complete_appointment(
    state: &CrmHttpState,
    ctx: &ActionContext,
    appointment_id: Uuid,
    payload: AppointmentTransition,
) -> DomainResult<AppointmentOut> {
    transition(
        state,
        ctx,
        appointment_id,
        &payload,
        "complete",
        Permission::AppointmentCheckIn,
        COMPLETE_FROM,
        AppointmentStatus::Completed,
        false,
    )
    .await
}

/// Cancel an appointment with a mandatory reason (`booked`/`confirmed`/`arrived` -> `cancelled`).
pub async fn cancel_appointment(
    state: &CrmHttpState,
    ctx: &ActionContext,
    appointment_id: Uuid,
    payload: AppointmentTransition,
) -> DomainResult<AppointmentOut> {
    transition(
        state,
        ctx,
        appointment_id,
        &payload,
        "cancel",
        Permission::AppointmentWrite,
        CANCEL_FROM,
        AppointmentStatus::Cancelled,
        true,
    )
    .await
}

/// Mark an appointment as missed / no-show (`booked`/`confirmed` -> `missed`).
pub async fn miss_appointment(
    state: &CrmHttpState,
    ctx: &ActionContext,
    appointment_id: Uuid,
    payload: AppointmentTransition,
) -> DomainResult<AppointmentOut> {
    transition(
        state,
        ctx,
        appointment_id,
        &payload,
        "miss",
        Permission::AppointmentCheckIn,
        MISS_FROM,
        AppointmentStatus::Missed,
        false,
    )
    .await
}

/// Day or week clinic schedule board with doctors, rooms, and room blocks.
///
/// Doctor-scoped callers receive only their own appointments and only themselves in `doctors`.
pub async fn list_schedule(
    state: &CrmHttpState,
    ctx: &ActionContext,
    day: NaiveDate,
    view: ScheduleView,
    doctor_id: Option<Uuid>,
) -> DomainResult<ScheduleOut> {
    require(ctx, Permission::AppointmentRead)?;

    let doctor_scoped = is_doctor_scoped(ctx);
    let effective_doctor_id = if doctor_scoped {
        ctx.actor_user_id
    } else {
        doctor_id
    };
    let days: i64 = match view {
        ScheduleView::Week => 7,
        ScheduleView::Day => 1,
    };
    let starts = day_start_vn(day);
    let ends = starts + Duration::days(days);
    let show_names = has_permission(ctx, Permission::PatientRead);

    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut tx = db.begin().await?;

    let rows: Vec<ScheduleJoinedRow> = sqlx::query_as(
        r#"
        SELECT
            a.id, a.clinic_id, a.patient_id, a.doctor_id, a.room_id, a.starts_at,
            a.duration_min, a.status, a.note, a.cancel_reason, a.cancelled_at,
            a.missed_at, a.created_by, a.version, a.updated_at,
            p.code AS patient_code,
            p.full_name AS patient_name,
            doc.display_name AS doctor_name,
            rm.name AS room_name,
            cr.display_name AS created_by_name
        FROM clinic.appointment a
        JOIN clinic.patient p
          ON p.id = a.patient_id AND p.clinic_id = a.clinic_id
        LEFT JOIN clinic.user_account doc
          ON doc.id = a.doctor_id AND doc.clinic_id = a.clinic_id
        LEFT JOIN clinic.room rm
          ON rm.id = a.room_id AND rm.clinic_id = a.clinic_id
        LEFT JOIN clinic.user_account cr
          ON cr.id = a.created_by AND cr.clinic_id = a.clinic_id
        WHERE a.clinic_id = $1
          AND a.starts_at >= $2
          AND a.starts_at < $3
          AND ($4::uuid IS NULL OR a.doctor_id = $4)
        ORDER BY a.starts_at ASC, a.id ASC
        LIMIT $5
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(starts.with_timezone(&Utc))
    .bind(ends.with_timezone(&Utc))
    .bind(effective_doctor_id)
    .bind(SCHEDULE_LIMIT)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let status = row.appt.status_enum()?;
        items.push(ScheduleItem {
            id: row.appt.id,
            patient_id: row.appt.patient_id,
            patient_code: row.patient_code,
            doctor_id: row.appt.doctor_id,
            room_id: row.appt.room_id,
            starts_at: to_vn(row.appt.starts_at),
            duration_min: row.appt.duration_min,
            status,
            note: row.appt.note,
            cancel_reason: row.appt.cancel_reason,
            cancelled_at: row.appt.cancelled_at.map(to_vn),
            missed_at: row.appt.missed_at.map(to_vn),
            created_by: row.appt.created_by,
            version: row.appt.version,
            patient_name: if show_names {
                Some(row.patient_name)
            } else {
                None
            },
            doctor_name: row.doctor_name,
            room_name: row.room_name,
            created_by_name: row.created_by_name,
        });
    }

    let room_rows: Vec<RoomRow> = sqlx::query_as(
        r#"
        SELECT id, name, capacity, active, version
        FROM clinic.room
        WHERE clinic_id = $1
        ORDER BY name ASC, id ASC
        "#,
    )
    .bind(ctx.clinic_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let end_day_exclusive = day + Duration::days(days);
    let block_rows: Vec<RoomBlockDbRow> = sqlx::query_as(
        r#"
        SELECT id, room_id, day, starts_at, ends_at, reason, created_by
        FROM clinic.room_block
        WHERE clinic_id = $1
          AND day >= $2
          AND day < $3
        ORDER BY day ASC, starts_at ASC, id ASC
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(day)
    .bind(end_day_exclusive)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let doctor_filter = if doctor_scoped {
        ctx.actor_user_id
    } else {
        None
    };
    let doctor_rows: Vec<DoctorRow> = sqlx::query_as(
        r#"
        SELECT id, display_name
        FROM clinic.user_account
        WHERE clinic_id = $1
          AND active IS TRUE
          AND role = ANY($2)
          AND ($3::uuid IS NULL OR id = $3)
        ORDER BY display_name ASC
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(DOCTOR_ROLES)
    .bind(doctor_filter)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    tx.commit().await.map_err(map_db_err)?;

    let doctors = doctor_rows
        .into_iter()
        .map(|d| ScheduleDoctor {
            id: d.id,
            name: d.display_name,
        })
        .collect();
    let rooms = room_rows
        .into_iter()
        .map(|r| ScheduleRoom {
            id: r.id,
            name: r.name,
            capacity: r.capacity,
            active: r.active,
            version: r.version,
        })
        .collect();
    let blocks = block_rows
        .into_iter()
        .map(|b| ScheduleBlock {
            id: b.id,
            room_id: b.room_id,
            day: b.day,
            start: b.starts_at.format("%H:%M").to_string(),
            end: b.ends_at.format("%H:%M").to_string(),
            reason: b.reason,
            created_by: b.created_by,
        })
        .collect();

    Ok(ScheduleOut {
        view,
        from_day: day,
        to_day: day + Duration::days(days - 1),
        doctor_id: effective_doctor_id,
        items,
        doctors,
        rooms,
        blocks,
    })
}

/// First available 15-minute start time on `day` for `patient_id` (and optional `doctor_id`).
pub async fn find_free_slot(
    state: &CrmHttpState,
    ctx: &ActionContext,
    patient_id: Uuid,
    doctor_id: Option<Uuid>,
    day: NaiveDate,
    duration_min: i32,
) -> DomainResult<FreeSlotOut> {
    require_any(
        ctx,
        &[Permission::AppointmentWrite, Permission::CrmTaskResolve],
    )?;

    let effective_doctor_id = if is_doctor_scoped(ctx) {
        let target = doctor_id.or(ctx.actor_user_id);
        own_only(ctx, target)?;
        target
    } else {
        doctor_id
    };

    if !(5..=480).contains(&duration_min) {
        return Err(DomainError::validation_failed("Thời lượng không hợp lệ."));
    }

    let opens = combine_vn(day, rules::work_start());
    let closes = combine_vn(day, rules::work_end());

    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut tx = db.begin().await?;

    let _ = patient_code_tx(&mut tx, ctx, patient_id).await?;
    check_doctor_tx(&mut tx, ctx, effective_doctor_id).await?;

    let rows: Vec<CandidateSlotRow> = sqlx::query_as(
        r#"
        SELECT id, patient_id, doctor_id, starts_at, duration_min, status
        FROM clinic.appointment
        WHERE clinic_id = $1
          AND NOT (status = ANY($2))
          AND starts_at < $3
          AND starts_at > $4
          AND (patient_id = $5 OR ($6::uuid IS NOT NULL AND doctor_id = $6))
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(FREE_STATUSES_STR)
    .bind(closes.with_timezone(&Utc))
    .bind((opens - Duration::minutes(MAX_DURATION_MIN)).with_timezone(&Utc))
    .bind(patient_id)
    .bind(effective_doctor_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    tx.commit().await.map_err(map_db_err)?;

    let mut existing = Vec::with_capacity(rows.len());
    for row in rows {
        existing.push(Slot {
            patient_id: row.patient_id,
            doctor_id: row.doctor_id,
            starts_at: to_vn(row.starts_at),
            duration_min: i64::from(row.duration_min),
            appointment_id: Some(row.id),
            status: parse_domain_status(&row.status)?,
        });
    }

    let clock = now_vn();
    let step = Duration::minutes(SLOT_STEP_MIN);
    let dur = Duration::minutes(i64::from(duration_min));
    let mut start = opens;
    while start + dur <= closes {
        if rules::validate_slot(start, i64::from(duration_min), clock, false).is_ok()
            && start > clock
        {
            let candidate = Slot {
                patient_id,
                doctor_id: effective_doctor_id,
                starts_at: start,
                duration_min: i64::from(duration_min),
                appointment_id: None,
                status: DomainStatus::Booked,
            };
            if rules::find_conflict(&candidate, &existing).is_none() {
                return Ok(FreeSlotOut {
                    starts_at: Some(start),
                });
            }
        }
        start += step;
    }

    Ok(FreeSlotOut { starts_at: None })
}
