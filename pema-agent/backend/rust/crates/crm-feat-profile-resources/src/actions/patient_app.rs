//! Patient app timeline notes ("Chăm sóc tại nhà") and the templated clinical brief.
//!
//! 1:1 Rust port of `pema/clinic/actions/patient_app.py`.

use std::collections::HashMap;
use std::str::FromStr;

use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Utc};
use crm_auth_http::extractors::VALIDATION_FAILED_MESSAGE;
use crm_contracts::appointments::AppointmentStatus;
use crm_contracts::common::{to_vn, JsonObject, VN_TZ};
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::patient_profile::{
    AppUpdateCreate, AppUpdateKind, AppUpdateOut, BriefApprove, BriefApprovedOut, BriefDraftOut,
    AFTERCARE_BLANK_MESSAGE, BRIEF_BLANK_MESSAGE, MAX_APP_UPDATE_CHARS, MAX_TEXT_CHARS,
};
use crm_contracts::{require, ActionContext, Permission};
use crm_db_core::{
    audit, load_patient_tx, map_db_err, names_of, now_utc, require_clinical_scope,
    require_patient_access, today_vn, ClinicDb, PatientRow, FREE_APPOINTMENT_STATUSES,
};
use serde_json::json;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgExecutor, Row};
use uuid::Uuid;

pub const LIST_LIMIT: i64 = 20;
pub const LIVE_PLAN_STATUSES: &[&str] = &["planned", "active"];
pub const OPEN_TASK_STATUSES: &[&str] = &["open", "rescheduled"];
pub const NOT_A_VISIT_STATUSES: &[&str] = &[
    FREE_APPOINTMENT_STATUSES[0],
    FREE_APPOINTMENT_STATUSES[1],
    AppointmentStatus::Completed.as_str(),
];
pub const NEXT_STEP_SENTENCE: &str =
    "Bước tiếp theo: bác sĩ đánh giá đáp ứng, xác nhận dữ liệu và quyết định kế hoạch.";

struct AppEventRow {
    id: Uuid,
    kind: String,
    body: String,
    created_by: Option<Uuid>,
    created_at: DateTime<Utc>,
}

impl<'r> FromRow<'r, PgRow> for AppEventRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            kind: row.try_get("kind")?,
            body: row.try_get("body")?,
            created_by: row.try_get("created_by")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

struct BriefPlanRow {
    id: Uuid,
    title: String,
    status: String,
    completed_sessions: i32,
    total_sessions: i32,
}

impl<'r> FromRow<'r, PgRow> for BriefPlanRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            title: row.try_get("title")?,
            status: row.try_get("status")?,
            completed_sessions: row.try_get("completed_sessions")?,
            total_sessions: row.try_get("total_sessions")?,
        })
    }
}

struct BriefSessionRow {
    id: Uuid,
    title: String,
    performed_at: DateTime<Utc>,
}

impl<'r> FromRow<'r, PgRow> for BriefSessionRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            title: row.try_get("title")?,
            performed_at: row.try_get("performed_at")?,
        })
    }
}

struct BriefAppointmentRow {
    id: Uuid,
    starts_at: DateTime<Utc>,
}

impl<'r> FromRow<'r, PgRow> for BriefAppointmentRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            starts_at: row.try_get("starts_at")?,
        })
    }
}

struct PatientBriefRow {
    id: Uuid,
    body: String,
    source_ids: Vec<String>,
    approved_by: Option<Uuid>,
    approved_at: DateTime<Utc>,
}

impl<'r> FromRow<'r, PgRow> for PatientBriefRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            body: row.try_get("body")?,
            source_ids: row.try_get("source_ids")?,
            approved_by: row.try_get("approved_by")?,
            approved_at: row.try_get("approved_at")?,
        })
    }
}

fn app_update_out(row: &AppEventRow, names: &HashMap<Uuid, String>) -> DomainResult<AppUpdateOut> {
    let kind = AppUpdateKind::from_str(&row.kind).map_err(|_| {
        tracing::error!(kind = %row.kind, "invalid kind stored in clinic.patient_app_event");
        DomainError::internal("Dữ liệu cập nhật ứng dụng bệnh nhân không hợp lệ.")
    })?;
    Ok(AppUpdateOut {
        id: row.id,
        kind,
        body: row.body.clone(),
        created_at: to_vn(row.created_at),
        by_name: row.created_by.and_then(|id| names.get(&id).cloned()),
    })
}

/// Put a note on the patient app timeline (`POST /patients/:patient_id/app-updates`).
pub async fn send_update(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
    payload: AppUpdateCreate,
) -> DomainResult<AppUpdateOut> {
    require(ctx, Permission::SessionWrite)?;

    if payload.body.chars().count() > MAX_APP_UPDATE_CHARS {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }

    let text = payload.body.trim();
    if text.is_empty() {
        return Err(DomainError::validation_failed(AFTERCARE_BLANK_MESSAGE));
    }

    let mut tx = db.begin().await?;
    load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_patient_access(&mut *tx, ctx, patient_id).await?;

    let created_at = now_utc();
    let row: AppEventRow = sqlx::query_as(
        r#"
        INSERT INTO clinic.patient_app_event (
            clinic_id, patient_id, kind, body, created_by, created_at
        )
        VALUES ($1, $2, $3, $4, $5, $6)
        RETURNING id, kind, body, created_by, created_at
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(patient_id)
    .bind(payload.kind.as_str())
    .bind(text)
    .bind(ctx.actor_user_id)
    .bind(created_at)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let mut details = JsonObject::new();
    details.insert("patient_id".to_string(), json!(patient_id.to_string()));
    details.insert("kind".to_string(), json!(payload.kind.as_str()));
    details.insert("chars".to_string(), json!(text.chars().count()));
    audit::record(
        &mut tx,
        ctx,
        "patient_app.send",
        "patient_app_event",
        Some(&row.id.to_string()),
        Some(details),
    )
    .await?;

    let names = names_of(&mut *tx, ctx.clinic_id, row.created_by).await?;
    tx.commit().await.map_err(map_db_err)?;

    app_update_out(&row, &names)
}

/// List latest notes on the patient app timeline, newest first (`GET /patients/:patient_id/app-updates`).
pub async fn list_updates(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
    kind: Option<AppUpdateKind>,
) -> DomainResult<Vec<AppUpdateOut>> {
    require(ctx, Permission::SessionRead)?;

    let mut tx = db.begin().await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_clinical_scope(&mut *tx, ctx, patient.id, patient.cs_owner_id).await?;

    let rows: Vec<AppEventRow> = sqlx::query_as(
        r#"
        SELECT id, kind, body, created_by, created_at
        FROM clinic.patient_app_event
        WHERE clinic_id = $1
          AND patient_id = $2
          AND ($3::text IS NULL OR kind = $3)
        ORDER BY created_at DESC
        LIMIT $4
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(patient_id)
    .bind(kind.map(AppUpdateKind::as_str))
    .bind(LIST_LIMIT)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let author_ids: Vec<Uuid> = rows.iter().filter_map(|r| r.created_by).collect();
    let names = names_of(&mut *tx, ctx.clinic_id, author_ids).await?;
    tx.commit().await.map_err(map_db_err)?;

    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        out.push(app_update_out(row, &names)?);
    }
    Ok(out)
}

fn format_day(value: NaiveDate) -> String {
    format!("{}/{}/{}", value.day(), value.month(), value.year())
}

fn age_on(birth: Option<NaiveDate>, today: NaiveDate) -> Option<i32> {
    let b = birth?;
    let mut years = today.year() - b.year();
    if (today.month(), today.day()) < (b.month(), b.day()) {
        years -= 1;
    }
    Some(years)
}

/// Build the templated patient brief text and `source_ids` strictly from stored clinic records.
pub async fn build_brief<'e, E>(
    executor: E,
    ctx: &ActionContext,
    patient: &PatientRow,
) -> DomainResult<(String, Vec<String>)>
where
    E: PgExecutor<'e> + Copy,
{
    let cid = ctx.clinic_id;
    let pid = patient.id;
    let today = today_vn();

    let plans: Vec<BriefPlanRow> = sqlx::query_as(
        r#"
        SELECT id, title, status, completed_sessions, total_sessions
        FROM clinic.treatment_plan
        WHERE clinic_id = $1
          AND patient_id = $2
        ORDER BY created_at DESC, id ASC
        "#,
    )
    .bind(cid)
    .bind(pid)
    .fetch_all(executor)
    .await
    .map_err(map_db_err)?;

    let lead = plans
        .iter()
        .find(|p| {
            LIVE_PLAN_STATUSES.contains(&p.status.as_str())
                && p.completed_sessions < p.total_sessions
        })
        .or_else(|| {
            plans
                .iter()
                .find(|p| LIVE_PLAN_STATUSES.contains(&p.status.as_str()))
        })
        .or_else(|| plans.first());

    let last: Option<BriefSessionRow> = sqlx::query_as(
        r#"
        SELECT id, title, performed_at
        FROM clinic.treatment_session
        WHERE clinic_id = $1
          AND patient_id = $2
          AND status = 'completed'
        ORDER BY performed_at DESC
        LIMIT 1
        "#,
    )
    .bind(cid)
    .bind(pid)
    .fetch_optional(executor)
    .await
    .map_err(map_db_err)?;

    let start_of_today = VN_TZ
        .from_local_datetime(
            &today
                .and_hms_opt(0, 0, 0)
                .expect("midnight is always a valid local time"),
        )
        .single()
        .expect("fixed +07:00 offset is unambiguous")
        .with_timezone(&Utc);

    let next_visit: Option<BriefAppointmentRow> = sqlx::query_as(
        r#"
        SELECT id, starts_at
        FROM clinic.appointment
        WHERE clinic_id = $1
          AND patient_id = $2
          AND NOT (status = ANY($3))
          AND starts_at >= $4
        ORDER BY starts_at ASC
        LIMIT 1
        "#,
    )
    .bind(cid)
    .bind(pid)
    .bind(NOT_A_VISIT_STATUSES)
    .bind(start_of_today)
    .fetch_optional(executor)
    .await
    .map_err(map_db_err)?;

    let task_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"
        SELECT id
        FROM clinic.crm_task
        WHERE clinic_id = $1
          AND patient_id = $2
          AND status = ANY($3)
        ORDER BY due_at ASC
        "#,
    )
    .bind(cid)
    .bind(pid)
    .bind(OPEN_TASK_STATUSES)
    .fetch_all(executor)
    .await
    .map_err(map_db_err)?;

    Ok(assemble_brief(
        patient,
        today,
        lead,
        last.as_ref(),
        next_visit.as_ref(),
        &task_ids,
    ))
}

async fn build_brief_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    ctx: &ActionContext,
    patient: &PatientRow,
) -> DomainResult<(String, Vec<String>)> {
    let cid = ctx.clinic_id;
    let pid = patient.id;
    let today = today_vn();

    let plans: Vec<BriefPlanRow> = sqlx::query_as(
        r#"
        SELECT id, title, status, completed_sessions, total_sessions
        FROM clinic.treatment_plan
        WHERE clinic_id = $1
          AND patient_id = $2
        ORDER BY created_at DESC, id ASC
        "#,
    )
    .bind(cid)
    .bind(pid)
    .fetch_all(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let lead = plans
        .iter()
        .find(|p| {
            LIVE_PLAN_STATUSES.contains(&p.status.as_str())
                && p.completed_sessions < p.total_sessions
        })
        .or_else(|| {
            plans
                .iter()
                .find(|p| LIVE_PLAN_STATUSES.contains(&p.status.as_str()))
        })
        .or_else(|| plans.first());

    let last: Option<BriefSessionRow> = sqlx::query_as(
        r#"
        SELECT id, title, performed_at
        FROM clinic.treatment_session
        WHERE clinic_id = $1
          AND patient_id = $2
          AND status = 'completed'
        ORDER BY performed_at DESC
        LIMIT 1
        "#,
    )
    .bind(cid)
    .bind(pid)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let start_of_today = VN_TZ
        .from_local_datetime(
            &today
                .and_hms_opt(0, 0, 0)
                .expect("midnight is always a valid local time"),
        )
        .single()
        .expect("fixed +07:00 offset is unambiguous")
        .with_timezone(&Utc);

    let next_visit: Option<BriefAppointmentRow> = sqlx::query_as(
        r#"
        SELECT id, starts_at
        FROM clinic.appointment
        WHERE clinic_id = $1
          AND patient_id = $2
          AND NOT (status = ANY($3))
          AND starts_at >= $4
        ORDER BY starts_at ASC
        LIMIT 1
        "#,
    )
    .bind(cid)
    .bind(pid)
    .bind(NOT_A_VISIT_STATUSES)
    .bind(start_of_today)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let task_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"
        SELECT id
        FROM clinic.crm_task
        WHERE clinic_id = $1
          AND patient_id = $2
          AND status = ANY($3)
        ORDER BY due_at ASC
        "#,
    )
    .bind(cid)
    .bind(pid)
    .bind(OPEN_TASK_STATUSES)
    .fetch_all(&mut **tx)
    .await
    .map_err(map_db_err)?;

    Ok(assemble_brief(patient, today, lead, last.as_ref(), next_visit.as_ref(), &task_ids))
}

fn assemble_brief(
    patient: &PatientRow,
    today: NaiveDate,
    lead: Option<&BriefPlanRow>,
    last: Option<&BriefSessionRow>,
    next_visit: Option<&BriefAppointmentRow>,
    task_ids: &[Uuid],
) -> (String, Vec<String>) {
    let mut sources: Vec<String> = Vec::new();
    let mut sentences: Vec<String> = Vec::new();

    match age_on(patient.birth_date, today) {
        Some(age) => sentences.push(format!("{}, {age} tuổi.", patient.full_name)),
        None => sentences.push(format!("{}.", patient.full_name)),
    }

    match lead {
        None => sentences.push("Chưa có liệu trình được thiết lập.".to_string()),
        Some(plan) => {
            sources.push(format!("plan:{}", plan.id));
            sentences.push(format!(
                "Liệu trình {}: đã hoàn tất {}/{} buổi.",
                plan.title, plan.completed_sessions, plan.total_sessions
            ));
        }
    }

    match last {
        None => {
            sentences.push("Lần gần nhất: Chưa ghi nhận.".to_string());
            sentences.push("Chưa có cập nhật sau điều trị.".to_string());
        }
        Some(sess) => {
            sources.push(format!("session:{}", sess.id));
            let day = to_vn(sess.performed_at).date_naive();
            sentences.push(format!("Lần gần nhất: {}.", format_day(day)));
            sentences.push(format!("Buổi gần nhất: {}.", sess.title));
        }
    }

    if let Some(upcoming) = next_visit {
        sources.push(format!("appointment:{}", upcoming.id));
        let day = to_vn(upcoming.starts_at).date_naive();
        sentences.push(format!("Hẹn tiếp theo: {}.", format_day(day)));
    } else if let Some(rec) = patient.recommendation_at {
        let late = (today - rec).num_days();
        if late > 0 {
            sentences.push(format!(
                "Dự kiến quay lại {}, đã quá hạn {late} ngày.",
                format_day(rec)
            ));
        } else {
            sentences.push(format!("Dự kiến quay lại: {}.", format_day(rec)));
        }
    } else {
        sentences.push("Chưa có lịch hẹn tiếp theo.".to_string());
    }

    if !patient.alerts.is_empty() {
        sentences.push(format!("Cần nhớ: {}.", patient.alerts.join("; ")));
    }

    if !task_ids.is_empty() {
        sources.extend(task_ids.iter().map(|id| format!("crm_task:{id}")));
        sentences.push(format!(
            "Có {} mục theo dõi chưa xử lý; cần kiểm tra trước buổi tiếp theo.",
            task_ids.len()
        ));
    } else {
        sentences.push("Không có mục theo dõi đang mở.".to_string());
    }

    sentences.push(NEXT_STEP_SENTENCE.to_string());
    (sentences.join(" "), sources)
}

async fn last_approved_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    ctx: &ActionContext,
    patient_id: Uuid,
) -> DomainResult<Option<BriefApprovedOut>> {
    let row: Option<PatientBriefRow> = sqlx::query_as(
        r#"
        SELECT id, body, source_ids, approved_by, approved_at
        FROM clinic.patient_brief
        WHERE clinic_id = $1
          AND patient_id = $2
        ORDER BY approved_at DESC
        LIMIT 1
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(patient_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let Some(row) = row else {
        return Ok(None);
    };

    let names = names_of(&mut **tx, ctx.clinic_id, row.approved_by).await?;
    Ok(Some(BriefApprovedOut {
        id: row.id,
        text: row.body,
        approved_by_name: row.approved_by.and_then(|id| names.get(&id).cloned()),
        approved_at: to_vn(row.approved_at),
        source_ids: row.source_ids,
    }))
}

/// Build the templated draft brief and return the last approved version (`GET /patients/:patient_id/brief`).
pub async fn get_brief(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
) -> DomainResult<BriefDraftOut> {
    require(ctx, Permission::SessionWrite)?;

    let mut tx = db.begin().await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_patient_access(&mut *tx, ctx, patient_id).await?;

    let (text, source_ids) = build_brief_tx(&mut tx, ctx, &patient).await?;
    let approved = last_approved_tx(&mut tx, ctx, patient_id).await?;
    tx.commit().await.map_err(map_db_err)?;

    Ok(BriefDraftOut {
        text,
        source_ids,
        approved,
    })
}

/// Doctor approves the edited brief (`POST /patients/:patient_id/brief/approve`).
pub async fn approve_brief(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
    payload: BriefApprove,
) -> DomainResult<BriefApprovedOut> {
    require(ctx, Permission::SessionWrite)?;

    if payload.text.chars().count() > MAX_TEXT_CHARS {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }

    let text = payload.text.trim();
    if text.is_empty() {
        return Err(DomainError::validation_failed(BRIEF_BLANK_MESSAGE));
    }

    let mut tx = db.begin().await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_patient_access(&mut *tx, ctx, patient_id).await?;

    let (_, sources) = build_brief_tx(&mut tx, ctx, &patient).await?;
    let approved_at = now_utc();

    let row_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO clinic.patient_brief (
            clinic_id, patient_id, body, source_ids, approved_by, approved_at
        )
        VALUES ($1, $2, $3, $4, $5, $6)
        RETURNING id
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(patient_id)
    .bind(text)
    .bind(&sources)
    .bind(ctx.actor_user_id)
    .bind(approved_at)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let mut details = JsonObject::new();
    details.insert("patient_id".to_string(), json!(patient_id.to_string()));
    details.insert("source_count".to_string(), json!(sources.len()));
    details.insert("chars".to_string(), json!(text.chars().count()));
    audit::record(
        &mut tx,
        ctx,
        "patient.brief_approve",
        "patient_brief",
        Some(&row_id.to_string()),
        Some(details),
    )
    .await?;

    let names = names_of(&mut *tx, ctx.clinic_id, ctx.actor_user_id).await?;
    tx.commit().await.map_err(map_db_err)?;

    Ok(BriefApprovedOut {
        id: row_id,
        text: text.to_string(),
        approved_by_name: ctx.actor_user_id.and_then(|id| names.get(&id).cloned()),
        approved_at: to_vn(approved_at),
        source_ids: sources,
    })
}
