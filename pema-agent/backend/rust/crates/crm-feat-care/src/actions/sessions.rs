//! Treatment sessions of the Buổi điều trị tab: list, record, complete, and review.
//!
//! 1:1 Rust port of `pema/clinic/actions/sessions.py`.
//! Audit details carry ids and field names only — never clinical text (`note`, `aftercare`).

use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use crm_auth_http::extractors::VALIDATION_FAILED_MESSAGE;
use crm_contracts::common::{JsonObject, VN_TZ};
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::patient_care::{
    SessionComplete, SessionCreate, SessionDetailOut, SessionReview,
};
use crm_contracts::{is_role, require, ActionContext, Permission};
use crm_db_core::{
    audit, check_version, current_media_consent, load_patient_tx, map_db_err, names_of, not_found,
    now_utc, require_clinical_scope, require_patient_access, version_conflict, ClinicDb,
    PatientRow, CLINICIAN_ROLES,
};
use crm_live::{LiveEventType, LivePublisher};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::mappers::{session_detail_out, TreatmentSessionRow};

pub const PLAN_FULL_MESSAGE: &str =
    "Kế hoạch đã đủ buổi. Hãy điều chỉnh kế hoạch trước khi thêm buổi mới.";
pub const NOTE_REQUIRED_MESSAGE: &str = "Hãy ghi đánh giá trước buổi.";
pub const AFTERCARE_REQUIRED_MESSAGE: &str = "Hãy nhập hướng dẫn chăm sóc sau buổi.";
pub const DATE_FUTURE_MESSAGE: &str = "Ngày buổi không được ở tương lai.";
pub const DATE_BEFORE_LAST_MESSAGE: &str = "Ngày buổi không được trước buổi điều trị gần nhất.";
pub const MISSING_PHOTO_REASON: &str = "Thiếu ảnh mốc đánh giá";
pub const MISSING_PHOTO_ACTION: &str =
    "Chụp bổ sung ảnh mốc của buổi điều trị vừa lưu (cần đồng ý hình ảnh).";
pub const RECOMMENDATION_AFTER_DAYS: i64 = 30;
pub const RECOMMENDATION_REASON: &str = "Bác sĩ hẹn đánh giá sau buổi";
pub const OPEN_TASK_STATUSES: &[&str] = &["open", "rescheduled"];

const VISIT_STATUSES: &[&str] = &["arrived", "in_progress"];

const SESSION_COLUMNS: &str = "\
    id, clinic_id, patient_id, plan_id, doctor_id, performed_at, protocol_id, \
    title, note, status, session_type, region, view, next_visit_on, aftercare, \
    consent_id, reviewed, reviewed_by, reviewed_at, created_by, version";

struct PlanProgressRow {
    id: Uuid,
    doctor_id: Option<Uuid>,
    total_sessions: i32,
    completed_sessions: i32,
    status: String,
    version: i32,
}

impl<'r> FromRow<'r, PgRow> for PlanProgressRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            doctor_id: row.try_get("doctor_id")?,
            total_sessions: row.try_get("total_sessions")?,
            completed_sessions: row.try_get("completed_sessions")?,
            status: row.try_get("status")?,
            version: row.try_get("version")?,
        })
    }
}

struct AppointmentIdVersion {
    id: Uuid,
    version: i32,
}

impl<'r> FromRow<'r, PgRow> for AppointmentIdVersion {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            version: row.try_get("version")?,
        })
    }
}

/// Stable `crm_task.task_key` for a session's missing-photo follow-up task.
pub fn missing_photo_task_key(session_id: Uuid) -> String {
    format!("MANUAL:missing_photo:{session_id}")
}

fn performed_at_for(day: NaiveDate) -> DateTime<Utc> {
    let stamp = now_utc().with_timezone(&VN_TZ);
    if day == stamp.date_naive() {
        stamp.with_timezone(&Utc)
    } else {
        VN_TZ
            .from_local_datetime(&day.and_hms_opt(12, 0, 0).expect("valid noon"))
            .single()
            .expect("fixed +07:00 offset is unambiguous")
            .with_timezone(&Utc)
    }
}

fn local_day(moment: DateTime<Utc>) -> NaiveDate {
    moment.with_timezone(&VN_TZ).date_naive()
}

fn clean(value: Option<&str>) -> String {
    value.unwrap_or("").trim().to_string()
}

fn non_empty(value: String) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

fn validate_session_create(payload: &SessionCreate) -> DomainResult<()> {
    let type_len = payload.session_type.chars().count();
    if type_len == 0
        || type_len > 80
        || payload.note.chars().count() > 2000
        || payload.aftercare.chars().count() > 2000
    {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    if let Some(ref proto) = payload.protocol_id {
        if proto.chars().count() > 60 {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    if let Some(ref region) = payload.region {
        if region.chars().count() > 60 {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    if let Some(ref view) = payload.view {
        if view.chars().count() > 60 {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    Ok(())
}

fn validate_session_complete(payload: &SessionComplete) -> DomainResult<()> {
    if let Some(ref note) = payload.note {
        if note.chars().count() > 2000 {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    if let Some(ref aftercare) = payload.aftercare {
        if aftercare.chars().count() > 2000 {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    Ok(())
}

async fn load_session_tx(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
    session_id: Uuid,
) -> DomainResult<TreatmentSessionRow> {
    let sql = format!(
        "SELECT {SESSION_COLUMNS} \
         FROM clinic.treatment_session \
         WHERE clinic_id = $1 AND id = $2"
    );
    sqlx::query_as(&sql)
        .bind(clinic_id)
        .bind(session_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| not_found("buổi điều trị"))
}

async fn load_plan_tx(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
    plan_id: Uuid,
    patient_id: Uuid,
) -> DomainResult<PlanProgressRow> {
    sqlx::query_as(
        r#"
        SELECT id, doctor_id, total_sessions, completed_sessions, status, version
        FROM clinic.treatment_plan
        WHERE clinic_id = $1
          AND id = $2
          AND patient_id = $3
        "#,
    )
    .bind(clinic_id)
    .bind(plan_id)
    .bind(patient_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?
    .ok_or_else(|| DomainError::validation_failed("Kế hoạch không thuộc người bệnh này."))
}

async fn last_visit_day_tx(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
    patient_id: Uuid,
    excluding: Option<Uuid>,
) -> DomainResult<Option<NaiveDate>> {
    let newest: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"
        SELECT performed_at
        FROM clinic.treatment_session
        WHERE clinic_id = $1
          AND patient_id = $2
          AND status = 'completed'
          AND ($3::uuid IS NULL OR id <> $3)
        ORDER BY performed_at DESC
        LIMIT 1
        "#,
    )
    .bind(clinic_id)
    .bind(patient_id)
    .bind(excluding)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    Ok(newest.map(local_day))
}

fn check_complete_inputs(note: &str, aftercare: &str) -> DomainResult<()> {
    if note.is_empty() {
        return Err(DomainError::validation_failed(NOTE_REQUIRED_MESSAGE));
    }
    if aftercare.is_empty() {
        return Err(DomainError::validation_failed(AFTERCARE_REQUIRED_MESSAGE));
    }
    Ok(())
}

async fn check_complete_date_tx(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
    row: &TreatmentSessionRow,
    day: NaiveDate,
) -> DomainResult<()> {
    if day > local_day(now_utc()) {
        return Err(DomainError::validation_failed(DATE_FUTURE_MESSAGE));
    }
    if let Some(last) = last_visit_day_tx(tx, clinic_id, row.patient_id, Some(row.id)).await? {
        if day < last {
            return Err(DomainError::validation_failed(DATE_BEFORE_LAST_MESSAGE));
        }
    }
    Ok(())
}

/// Complete `row` inside the caller's transaction; returns `(updated_row, task_created, visit_completed)`.
async fn finish_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    patient: &PatientRow,
    row: TreatmentSessionRow,
    with_photo: bool,
) -> DomainResult<(TreatmentSessionRow, bool, bool)> {
    let mut plan_progress: Option<(i32, i32)> = None;
    if let Some(plan_id) = row.plan_id {
        let plan = load_plan_tx(tx, ctx.clinic_id, plan_id, row.patient_id).await?;
        if plan.completed_sessions >= plan.total_sessions {
            return Err(DomainError::invalid_state(PLAN_FULL_MESSAGE));
        }
        let next_completed = plan.completed_sessions + 1;
        let mut next_status = if plan.status == "planned" {
            "active".to_string()
        } else {
            plan.status.clone()
        };
        if next_completed >= plan.total_sessions {
            next_status = "completed".to_string();
        }
        let res = sqlx::query(
            r#"
            UPDATE clinic.treatment_plan
            SET completed_sessions = $1,
                status = $2,
                version = version + 1
            WHERE id = $3
              AND clinic_id = $4
              AND version = $5
            "#,
        )
        .bind(next_completed)
        .bind(&next_status)
        .bind(plan.id)
        .bind(ctx.clinic_id)
        .bind(plan.version)
        .execute(&mut **tx)
        .await
        .map_err(map_db_err)?;
        if res.rows_affected() == 0 {
            return Err(version_conflict());
        }
        plan_progress = Some((next_completed, plan.total_sessions));
    }

    let kind = row
        .session_type
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("Buổi điều trị");
    let title = match plan_progress {
        Some((completed, total)) => format!("Buổi {completed}/{total} · {kind}"),
        None => kind.to_string(),
    };
    let doctor_id = row.doctor_id.or_else(|| {
        if is_role(ctx, CLINICIAN_ROLES) {
            ctx.actor_user_id
        } else {
            patient.doctor_id
        }
    });
    let consent = current_media_consent(&mut **tx, ctx.clinic_id, row.patient_id).await?;
    let consent_id = consent.map(|c| c.id);
    let reviewed_at = now_utc();

    let update_session_sql = format!(
        "UPDATE clinic.treatment_session \
         SET title = $1, status = 'completed', reviewed = true, reviewed_by = $2, \
             reviewed_at = $3, doctor_id = $4, consent_id = $5, note = $6, \
             aftercare = $7, next_visit_on = $8, performed_at = $9, \
             version = version + 1 \
         WHERE id = $10 AND clinic_id = $11 AND version = $12 \
         RETURNING {SESSION_COLUMNS}"
    );
    let updated_row: TreatmentSessionRow = sqlx::query_as(&update_session_sql)
        .bind(&title)
        .bind(ctx.actor_user_id)
        .bind(reviewed_at)
        .bind(doctor_id)
        .bind(consent_id)
        .bind(&row.note)
        .bind(&row.aftercare)
        .bind(row.next_visit_on)
        .bind(row.performed_at)
        .bind(row.id)
        .bind(ctx.clinic_id)
        .bind(row.version)
        .fetch_optional(&mut **tx)
        .await
        .map_err(map_db_err)?
        .ok_or_else(version_conflict)?;

    let day = local_day(updated_row.performed_at);
    let day_start_utc = VN_TZ
        .from_local_datetime(&day.and_hms_opt(0, 0, 0).expect("valid midnight"))
        .single()
        .expect("fixed +07:00 offset is unambiguous")
        .with_timezone(&Utc);
    let day_end_utc = day_start_utc + Duration::days(1);

    let visit: Option<AppointmentIdVersion> = sqlx::query_as(
        r#"
        SELECT id, version
        FROM clinic.appointment
        WHERE clinic_id = $1
          AND patient_id = $2
          AND status = ANY($3)
          AND starts_at >= $4
          AND starts_at < $5
        ORDER BY starts_at ASC
        LIMIT 1
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(updated_row.patient_id)
    .bind(VISIT_STATUSES)
    .bind(day_start_utc)
    .bind(day_end_utc)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let visit_completed = if let Some(v) = visit {
        let res = sqlx::query(
            r#"
            UPDATE clinic.appointment
            SET status = 'completed',
                version = version + 1
            WHERE id = $1
              AND clinic_id = $2
              AND version = $3
            "#,
        )
        .bind(v.id)
        .bind(ctx.clinic_id)
        .bind(v.version)
        .execute(&mut **tx)
        .await
        .map_err(map_db_err)?;
        if res.rows_affected() == 0 {
            return Err(version_conflict());
        }
        true
    } else {
        false
    };

    let recommendation_at = updated_row
        .next_visit_on
        .unwrap_or_else(|| day + Duration::days(RECOMMENDATION_AFTER_DAYS));
    let patient_dirty = patient.recommendation_at != Some(recommendation_at)
        || patient.expected_visit_source.as_deref() != Some("doctor_recommendation")
        || patient.expected_visit_reason.as_deref() != Some(RECOMMENDATION_REASON);
    if patient_dirty {
        let res = sqlx::query(
            r#"
            UPDATE clinic.patient
            SET recommendation_at = $1,
                expected_visit_source = $2,
                expected_visit_reason = $3,
                version = version + 1
            WHERE id = $4
              AND clinic_id = $5
              AND version = $6
            "#,
        )
        .bind(recommendation_at)
        .bind("doctor_recommendation")
        .bind(RECOMMENDATION_REASON)
        .bind(patient.id)
        .bind(ctx.clinic_id)
        .bind(patient.version)
        .execute(&mut **tx)
        .await
        .map_err(map_db_err)?;
        if res.rows_affected() == 0 {
            return Err(version_conflict());
        }
    }

    let mut task_created = false;
    if !with_photo {
        let task_key = missing_photo_task_key(updated_row.id);
        let existing: Option<Uuid> = sqlx::query_scalar(
            r#"
            SELECT id
            FROM clinic.crm_task
            WHERE clinic_id = $1
              AND task_key = $2
            "#,
        )
        .bind(ctx.clinic_id)
        .bind(&task_key)
        .fetch_optional(&mut **tx)
        .await
        .map_err(map_db_err)?;

        if existing.is_none() {
            let source_event_id = updated_row.id.to_string();
            sqlx::query(
                r#"
                INSERT INTO clinic.crm_task (
                    clinic_id, task_key, patient_id, rule_key, reason, priority,
                    status, owner_user_id, due_at, suggested_action,
                    source_event_id, related_plan_id
                )
                VALUES ($1, $2, $3, 'manual', $4, 'normal', 'open', $5, $6, $7, $8, $9)
                "#,
            )
            .bind(ctx.clinic_id)
            .bind(&task_key)
            .bind(updated_row.patient_id)
            .bind(MISSING_PHOTO_REASON)
            .bind(patient.cs_owner_id)
            .bind(now_utc())
            .bind(MISSING_PHOTO_ACTION)
            .bind(&source_event_id)
            .bind(updated_row.plan_id)
            .execute(&mut **tx)
            .await
            .map_err(map_db_err)?;
            task_created = true;
        }
    }

    Ok((updated_row, task_created, visit_completed))
}

fn opt_uuid_json(value: Option<Uuid>) -> Value {
    match value {
        Some(id) => Value::String(id.to_string()),
        None => Value::Null,
    }
}

fn opt_str_json(value: Option<&str>) -> Value {
    match value {
        Some(s) => Value::String(s.to_string()),
        None => Value::Null,
    }
}

/// List treatment sessions of one patient with clinical text (`Permission::SessionRead`, clinical-scoped).
pub async fn list_sessions(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
) -> DomainResult<Vec<SessionDetailOut>> {
    require(ctx, Permission::SessionRead)?;

    let mut tx = db.begin().await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_clinical_scope(&mut *tx, ctx, patient.id, patient.cs_owner_id).await?;

    let sql = format!(
        "SELECT {SESSION_COLUMNS} \
         FROM clinic.treatment_session \
         WHERE clinic_id = $1 AND patient_id = $2 \
         ORDER BY performed_at DESC, id ASC"
    );
    let rows: Vec<TreatmentSessionRow> = sqlx::query_as(&sql)
        .bind(ctx.clinic_id)
        .bind(patient_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_db_err)?;

    let names = names_of(
        &mut *tx,
        ctx.clinic_id,
        rows.iter().filter_map(|r| r.doctor_id),
    )
    .await?;

    let patient_id_str = patient_id.to_string();
    audit::record(
        &mut tx,
        ctx,
        "session.list",
        "patient",
        Some(&patient_id_str),
        None,
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;

    Ok(rows
        .iter()
        .map(|row| {
            let doctor_name = row.doctor_id.and_then(|id| names.get(&id).cloned());
            session_detail_out(row, doctor_name)
        })
        .collect())
}

/// Record a treatment session; when `payload.complete` is `true`, finishes it in the same
/// transaction and emits `LiveEventType::TasksChanged` after commit if a missing-photo task was created.
pub async fn create_session(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
    payload: SessionCreate,
    live: Option<&LivePublisher>,
) -> DomainResult<SessionDetailOut> {
    require(ctx, Permission::SessionWrite)?;
    validate_session_create(&payload)?;

    let mut tx = db.begin().await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_patient_access(&mut *tx, ctx, patient_id).await?;

    let plan = if let Some(plan_id) = payload.plan_id {
        Some(load_plan_tx(&mut tx, ctx.clinic_id, plan_id, patient_id).await?)
    } else {
        None
    };

    let note = clean(Some(&payload.note));
    let aftercare = clean(Some(&payload.aftercare));
    let protocol_id = payload
        .protocol_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let doctor_id = if is_role(ctx, CLINICIAN_ROLES) {
        ctx.actor_user_id
    } else if let Some(ref p) = plan {
        p.doctor_id
    } else {
        patient.doctor_id
    };
    let performed_at = performed_at_for(payload.performed_on);

    let insert_sql = format!(
        "INSERT INTO clinic.treatment_session ( \
            clinic_id, patient_id, plan_id, doctor_id, performed_at, protocol_id, \
            title, note, status, session_type, region, view, next_visit_on, \
            aftercare, created_by \
         ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'scheduled', $9, $10, $11, $12, $13, $14) \
         RETURNING {SESSION_COLUMNS}"
    );
    let mut row: TreatmentSessionRow = sqlx::query_as(&insert_sql)
        .bind(ctx.clinic_id)
        .bind(patient_id)
        .bind(payload.plan_id)
        .bind(doctor_id)
        .bind(performed_at)
        .bind(&protocol_id)
        .bind(&payload.session_type)
        .bind(non_empty(note.clone()))
        .bind(&payload.session_type)
        .bind(&payload.region)
        .bind(&payload.view)
        .bind(payload.next_visit_on)
        .bind(non_empty(aftercare.clone()))
        .bind(ctx.actor_user_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_db_err)?;

    let mut task_created = false;
    let mut visit_completed = false;
    if payload.complete {
        check_complete_inputs(&note, &aftercare)?;
        check_complete_date_tx(&mut tx, ctx.clinic_id, &row, payload.performed_on).await?;
        let (finished, created, visited) =
            finish_tx(&mut tx, ctx, &patient, row, payload.with_photo).await?;
        row = finished;
        task_created = created;
        visit_completed = visited;
    }

    let mut details = JsonObject::new();
    details.insert("patient_id".to_string(), json!(patient_id.to_string()));
    details.insert("plan_id".to_string(), opt_uuid_json(row.plan_id));
    details.insert(
        "protocol_id".to_string(),
        opt_str_json(row.protocol_id.as_deref()),
    );
    details.insert("missing_photo_task".to_string(), json!(task_created));
    details.insert("appointment_completed".to_string(), json!(visit_completed));

    let row_id = row.id.to_string();
    audit::record(
        &mut tx,
        ctx,
        if payload.complete {
            "session.complete"
        } else {
            "session.create"
        },
        "treatment_session",
        Some(&row_id),
        Some(details),
    )
    .await?;

    let names = names_of(&mut *tx, ctx.clinic_id, row.doctor_id.into_iter()).await?;
    let doctor_name = row.doctor_id.and_then(|id| names.get(&id).cloned());
    let out = session_detail_out(&row, doctor_name);

    tx.commit().await.map_err(map_db_err)?;

    if task_created {
        if let Some(publisher) = live {
            publisher.emit(LiveEventType::TasksChanged, None);
        }
    }

    Ok(out)
}

/// Complete a previously recorded (`scheduled`) treatment session (`Permission::SessionWrite`).
pub async fn complete_session(
    db: &ClinicDb,
    ctx: &ActionContext,
    session_id: Uuid,
    payload: SessionComplete,
    live: Option<&LivePublisher>,
) -> DomainResult<SessionDetailOut> {
    require(ctx, Permission::SessionWrite)?;
    validate_session_complete(&payload)?;

    let mut tx = db.begin().await?;
    let mut row = load_session_tx(&mut tx, ctx.clinic_id, session_id).await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, row.patient_id).await?;
    require_patient_access(&mut *tx, ctx, row.patient_id).await?;
    check_version(row.version, payload.version)?;

    if row.status != "scheduled" {
        return Err(DomainError::invalid_state(
            "Buổi điều trị này đã được hoàn tất hoặc đã hủy.",
        ));
    }

    if let Some(ref note) = payload.note {
        row.note = non_empty(clean(Some(note)));
    }
    if let Some(ref aftercare) = payload.aftercare {
        row.aftercare = non_empty(clean(Some(aftercare)));
    }
    if let Some(next_visit_on) = payload.next_visit_on {
        row.next_visit_on = Some(next_visit_on);
    }

    let day = payload
        .performed_on
        .unwrap_or_else(|| local_day(row.performed_at));
    let final_note = clean(row.note.as_deref());
    let final_aftercare = clean(row.aftercare.as_deref());
    check_complete_inputs(&final_note, &final_aftercare)?;
    check_complete_date_tx(&mut tx, ctx.clinic_id, &row, day).await?;

    if payload.performed_on.is_some() {
        row.performed_at = performed_at_for(day);
    }

    let (finished, task_created, visit_completed) =
        finish_tx(&mut tx, ctx, &patient, row, payload.with_photo).await?;

    let mut details = JsonObject::new();
    details.insert(
        "patient_id".to_string(),
        json!(finished.patient_id.to_string()),
    );
    details.insert("plan_id".to_string(), opt_uuid_json(finished.plan_id));
    details.insert(
        "protocol_id".to_string(),
        opt_str_json(finished.protocol_id.as_deref()),
    );
    details.insert("missing_photo_task".to_string(), json!(task_created));
    details.insert("appointment_completed".to_string(), json!(visit_completed));

    let row_id = finished.id.to_string();
    audit::record(
        &mut tx,
        ctx,
        "session.complete",
        "treatment_session",
        Some(&row_id),
        Some(details),
    )
    .await?;

    let names = names_of(&mut *tx, ctx.clinic_id, finished.doctor_id.into_iter()).await?;
    let doctor_name = finished.doctor_id.and_then(|id| names.get(&id).cloned());
    let out = session_detail_out(&finished, doctor_name);

    tx.commit().await.map_err(map_db_err)?;

    if task_created {
        if let Some(publisher) = live {
            publisher.emit(LiveEventType::TasksChanged, None);
        }
    }

    Ok(out)
}

/// Clinician sign-off of a completed session (`Permission::SessionWrite`).
/// Reviewing an already-reviewed session changes nothing.
pub async fn review_session(
    db: &ClinicDb,
    ctx: &ActionContext,
    session_id: Uuid,
    payload: SessionReview,
) -> DomainResult<SessionDetailOut> {
    require(ctx, Permission::SessionWrite)?;

    let mut tx = db.begin().await?;
    let row = load_session_tx(&mut tx, ctx.clinic_id, session_id).await?;
    require_patient_access(&mut *tx, ctx, row.patient_id).await?;

    if row.status != "completed" {
        return Err(DomainError::invalid_state(
            "Chỉ buổi đã hoàn tất mới cần duyệt.",
        ));
    }

    let final_row = if !row.reviewed {
        check_version(row.version, payload.version)?;
        let update_sql = format!(
            "UPDATE clinic.treatment_session \
             SET reviewed = true, reviewed_by = $1, reviewed_at = $2, version = version + 1 \
             WHERE id = $3 AND clinic_id = $4 AND version = $5 \
             RETURNING {SESSION_COLUMNS}"
        );
        let updated: TreatmentSessionRow = sqlx::query_as(&update_sql)
            .bind(ctx.actor_user_id)
            .bind(now_utc())
            .bind(row.id)
            .bind(ctx.clinic_id)
            .bind(row.version)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_db_err)?
            .ok_or_else(version_conflict)?;

        let mut details = JsonObject::new();
        details.insert(
            "patient_id".to_string(),
            json!(updated.patient_id.to_string()),
        );
        let row_id = updated.id.to_string();
        audit::record(
            &mut tx,
            ctx,
            "session.review",
            "treatment_session",
            Some(&row_id),
            Some(details),
        )
        .await?;
        updated
    } else {
        row
    };

    let names = names_of(&mut *tx, ctx.clinic_id, final_row.doctor_id.into_iter()).await?;
    let doctor_name = final_row.doctor_id.and_then(|id| names.get(&id).cloned());
    let out = session_detail_out(&final_row, doctor_name);

    tx.commit().await.map_err(map_db_err)?;

    Ok(out)
}
