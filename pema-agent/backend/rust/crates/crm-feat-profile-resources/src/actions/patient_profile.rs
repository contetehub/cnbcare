//! Patient 360 doctor/finance records: "Thông tin cần nhớ", "Tiền sử & chẩn đoán",
//! "Ngày dự kiến quay lại", "Thêm dịch vụ vào liệu trình", and the finance tab read model.
//!
//! 1:1 Rust port of `pema/clinic/actions/patient_profile.py` and the U9 subset of
//! `pema/clinic/actions/plans.py` (`add_service_plan`, `finance_tab`).

use std::sync::LazyLock;

use chrono::{DateTime, NaiveDate, Utc};
use crm_auth_http::extractors::VALIDATION_FAILED_MESSAGE;
use crm_contracts::common::{to_vn, JsonObject};
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::patient_care::{PlanStatus, MAX_PLAN_SESSIONS};
use crm_contracts::patient_profile::{
    AlertsOut, AlertsUpdate, ClinicalNoteOut, ClinicalNoteUpdate, ExpectedReturnOut,
    ExpectedReturnUpdate, PatientFinanceTabOut, ServicePlanCreate, CLINICAL_NOTE_BLANK_MESSAGE,
    EXPECTED_RETURN_INVALID_MESSAGE, EXPECTED_SOURCES, MAX_ALERTS, MAX_ALERT_CHARS, MAX_TEXT_CHARS,
};
use crm_contracts::patients::TreatmentPlanOut;
use crm_contracts::{has_permission, require, ActionContext, Permission};
use crm_db_core::{
    audit, is_unique_violation, load_patient_tx, map_db_err, names_of, not_found, now_utc,
    require_clinical_scope, require_patient_access, service_terms_snapshot_tx, version_conflict,
    ClinicDb,
};
use regex::Regex;
use serde_json::json;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, Row};
use uuid::Uuid;

pub const ALERT_TOO_LONG_MESSAGE: &str = "Mỗi cảnh báo tối đa 200 ký tự.";
pub const ALERTS_TOO_MANY_MESSAGE: &str = "Tối đa 20 cảnh báo.";
pub const DISCOUNT_TOO_HIGH_MESSAGE: &str =
    "Giảm giá không được vượt quá giá niêm yết của liệu trình.";
pub const SERVICE_INACTIVE_MESSAGE: &str = "Dịch vụ đã ngừng dùng, chưa thể thêm vào liệu trình.";
pub const MAX_DISCOUNT_VND: i64 = 10_000_000_000;
pub const MAX_EXPECTED_DATE_CHARS: usize = 10;
pub const MAX_EXPECTED_REASON_CHARS: usize = 200;
pub const MAX_EXPECTED_SOURCE_CHARS: usize = 40;

static ISO_DAY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d{4}-\d{2}-\d{2}$").expect("valid ISO day regex"));

fn is_python_line_break(ch: char) -> bool {
    matches!(
        ch,
        '\n' | '\r'
            | '\u{000b}'
            | '\u{000c}'
            | '\u{001c}'
            | '\u{001d}'
            | '\u{001e}'
            | '\u{0085}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

/// Normalise "Thông tin cần nhớ" lines: split any embedded line breaks, trim each part, and drop blanks.
pub fn normalise_alerts(lines: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for line in lines {
        for part in line.split(is_python_line_break) {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

/// Parse and validate "Ngày dự kiến quay lại" (calendar `YYYY-MM-DD`, non-blank reason, allowed source).
pub fn parse_expected_return(payload: &ExpectedReturnUpdate) -> DomainResult<(NaiveDate, String, String)> {
    let day = if ISO_DAY_RE.is_match(&payload.date) {
        NaiveDate::parse_from_str(&payload.date, "%Y-%m-%d").ok()
    } else {
        None
    };
    let reason = payload.reason.trim();
    let Some(day) = day else {
        return Err(DomainError::validation_failed(EXPECTED_RETURN_INVALID_MESSAGE));
    };
    if reason.is_empty() || !EXPECTED_SOURCES.contains(&payload.source.as_str()) {
        return Err(DomainError::validation_failed(EXPECTED_RETURN_INVALID_MESSAGE));
    }
    Ok((day, reason.to_string(), payload.source.clone()))
}

fn plan_money_visible(ctx: &ActionContext) -> bool {
    has_permission(ctx, Permission::FinanceRead)
        || has_permission(ctx, Permission::FinanceCollect)
        || has_permission(ctx, Permission::FinanceWrite)
}

struct ClinicalNoteRow {
    history: String,
    diagnosis: String,
    reviewed_by: Option<Uuid>,
    reviewed_at: DateTime<Utc>,
}

impl<'r> FromRow<'r, PgRow> for ClinicalNoteRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            history: row.try_get("history")?,
            diagnosis: row.try_get("diagnosis")?,
            reviewed_by: row.try_get("reviewed_by")?,
            reviewed_at: row.try_get("reviewed_at")?,
        })
    }
}

struct ClinicalNoteLockRow {
    id: Uuid,
    version: i32,
}

impl<'r> FromRow<'r, PgRow> for ClinicalNoteLockRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            version: row.try_get("version")?,
        })
    }
}

struct ServiceBriefRow {
    id: Uuid,
    code: String,
    name: String,
    active: bool,
    terms_version: i32,
}

impl<'r> FromRow<'r, PgRow> for ServiceBriefRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            code: row.try_get("code")?,
            name: row.try_get("name")?,
            active: row.try_get("active")?,
            terms_version: row.try_get("terms_version")?,
        })
    }
}

struct TreatmentPlanRow {
    id: Uuid,
    episode_id: Option<Uuid>,
    service_code: String,
    title: String,
    total_sessions: i32,
    completed_sessions: i32,
    status: String,
    goal: Option<String>,
    doctor_id: Option<Uuid>,
    version: i32,
    unit_price_vnd: Option<i64>,
    discount_vnd: Option<i64>,
    agreed_price_vnd: Option<i64>,
    service_terms_version: Option<i32>,
}

impl<'r> FromRow<'r, PgRow> for TreatmentPlanRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            episode_id: row.try_get("episode_id")?,
            service_code: row.try_get("service_code")?,
            title: row.try_get("title")?,
            total_sessions: row.try_get("total_sessions")?,
            completed_sessions: row.try_get("completed_sessions")?,
            status: row.try_get("status")?,
            goal: row.try_get("goal")?,
            doctor_id: row.try_get("doctor_id")?,
            version: row.try_get("version")?,
            unit_price_vnd: row.try_get("unit_price_vnd")?,
            discount_vnd: row.try_get("discount_vnd")?,
            agreed_price_vnd: row.try_get("agreed_price_vnd")?,
            service_terms_version: row.try_get("service_terms_version")?,
        })
    }
}

fn plan_out(row: &TreatmentPlanRow, money: bool) -> TreatmentPlanOut {
    TreatmentPlanOut {
        id: row.id,
        episode_id: row.episode_id,
        service_code: row.service_code.clone(),
        title: row.title.clone(),
        total_sessions: row.total_sessions,
        completed_sessions: row.completed_sessions,
        status: row.status.clone(),
        goal: row.goal.clone(),
        doctor_id: row.doctor_id,
        version: row.version,
        unit_price_vnd: if money { row.unit_price_vnd } else { None },
        discount_vnd: if money { row.discount_vnd } else { None },
        agreed_price_vnd: if money { row.agreed_price_vnd } else { None },
        service_terms_version: if money {
            row.service_terms_version
        } else {
            None
        },
    }
}

/// Save "Thông tin cần nhớ" on `clinic.patient.alerts` (`PUT /patients/:patient_id/alerts`).
pub async fn save_alerts(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
    payload: AlertsUpdate,
) -> DomainResult<AlertsOut> {
    require(ctx, Permission::SessionWrite)?;

    let alerts = normalise_alerts(&payload.alerts);
    if alerts.len() > MAX_ALERTS {
        return Err(DomainError::validation_failed(ALERTS_TOO_MANY_MESSAGE));
    }
    if alerts.iter().any(|line| line.chars().count() > MAX_ALERT_CHARS) {
        return Err(DomainError::validation_failed(ALERT_TOO_LONG_MESSAGE));
    }

    let mut tx = db.begin().await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_patient_access(&mut *tx, ctx, patient_id).await?;

    let before = patient.alerts.len();
    let updated = sqlx::query(
        r#"
        UPDATE clinic.patient
        SET alerts = $1,
            version = version + 1
        WHERE id = $2
          AND clinic_id = $3
          AND version = $4
        "#,
    )
    .bind(&alerts)
    .bind(patient.id)
    .bind(ctx.clinic_id)
    .bind(patient.version)
    .execute(&mut *tx)
    .await
    .map_err(map_db_err)?;

    if updated.rows_affected() == 0 {
        return Err(version_conflict());
    }

    let mut details = JsonObject::new();
    details.insert("count_before".to_string(), json!(before));
    details.insert("count_after".to_string(), json!(alerts.len()));
    audit::record(
        &mut tx,
        ctx,
        "patient.alerts_save",
        "patient",
        Some(&patient.id.to_string()),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    Ok(AlertsOut { alerts })
}

/// Read "Tiền sử & chẩn đoán" (`GET /patients/:patient_id/clinical-note`).
pub async fn get_clinical_note(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
) -> DomainResult<ClinicalNoteOut> {
    require(ctx, Permission::SessionRead)?;

    let mut tx = db.begin().await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_clinical_scope(&mut *tx, ctx, patient.id, patient.cs_owner_id).await?;

    let row: Option<ClinicalNoteRow> = sqlx::query_as(
        r#"
        SELECT history, diagnosis, reviewed_by, reviewed_at
        FROM clinic.patient_clinical_note
        WHERE clinic_id = $1
          AND patient_id = $2
        LIMIT 1
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(patient_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let Some(row) = row else {
        tx.commit().await.map_err(map_db_err)?;
        return Ok(ClinicalNoteOut::default());
    };

    let names = names_of(&mut *tx, ctx.clinic_id, row.reviewed_by).await?;
    tx.commit().await.map_err(map_db_err)?;

    Ok(ClinicalNoteOut {
        history: row.history,
        diagnosis: row.diagnosis,
        reviewed_by_name: row.reviewed_by.and_then(|id| names.get(&id).cloned()),
        reviewed_at: Some(to_vn(row.reviewed_at)),
    })
}

/// Save "Tiền sử & chẩn đoán" (`PUT /patients/:patient_id/clinical-note`).
pub async fn save_clinical_note(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
    payload: ClinicalNoteUpdate,
) -> DomainResult<ClinicalNoteOut> {
    require(ctx, Permission::SessionWrite)?;

    if payload.history.chars().count() > MAX_TEXT_CHARS
        || payload.diagnosis.chars().count() > MAX_TEXT_CHARS
    {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }

    let history = payload.history.trim();
    let diagnosis = payload.diagnosis.trim();
    if history.is_empty() || diagnosis.is_empty() {
        return Err(DomainError::validation_failed(CLINICAL_NOTE_BLANK_MESSAGE));
    }

    let mut tx = db.begin().await?;
    load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_patient_access(&mut *tx, ctx, patient_id).await?;

    let existing: Option<ClinicalNoteLockRow> = sqlx::query_as(
        r#"
        SELECT id, version
        FROM clinic.patient_clinical_note
        WHERE clinic_id = $1
          AND patient_id = $2
        FOR UPDATE
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(patient_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let stamp = now_utc();
    let (row_id, created) = match existing {
        None => {
            let inserted: Result<Uuid, sqlx::Error> = sqlx::query_scalar(
                r#"
                INSERT INTO clinic.patient_clinical_note (
                    clinic_id, patient_id, history, diagnosis, reviewed_by, reviewed_at
                )
                VALUES ($1, $2, $3, $4, $5, $6)
                RETURNING id
                "#,
            )
            .bind(ctx.clinic_id)
            .bind(patient_id)
            .bind(history)
            .bind(diagnosis)
            .bind(ctx.actor_user_id)
            .bind(stamp)
            .fetch_one(&mut *tx)
            .await;

            match inserted {
                Ok(id) => (id, true),
                Err(err) if is_unique_violation(&err) => return Err(version_conflict()),
                Err(err) => return Err(map_db_err(err)),
            }
        }
        Some(locked) => {
            let updated = sqlx::query(
                r#"
                UPDATE clinic.patient_clinical_note
                SET history = $1,
                    diagnosis = $2,
                    reviewed_by = $3,
                    reviewed_at = $4,
                    version = version + 1
                WHERE id = $5
                  AND clinic_id = $6
                  AND version = $7
                "#,
            )
            .bind(history)
            .bind(diagnosis)
            .bind(ctx.actor_user_id)
            .bind(stamp)
            .bind(locked.id)
            .bind(ctx.clinic_id)
            .bind(locked.version)
            .execute(&mut *tx)
            .await
            .map_err(map_db_err)?;

            if updated.rows_affected() == 0 {
                return Err(version_conflict());
            }
            (locked.id, false)
        }
    };

    let mut details = JsonObject::new();
    details.insert("patient_id".to_string(), json!(patient_id.to_string()));
    details.insert("created".to_string(), json!(created));
    details.insert("fields".to_string(), json!(["history", "diagnosis"]));
    audit::record(
        &mut tx,
        ctx,
        "patient.clinical_note_save",
        "patient_clinical_note",
        Some(&row_id.to_string()),
        Some(details),
    )
    .await?;

    let names = names_of(&mut *tx, ctx.clinic_id, ctx.actor_user_id).await?;
    tx.commit().await.map_err(map_db_err)?;

    Ok(ClinicalNoteOut {
        history: history.to_string(),
        diagnosis: diagnosis.to_string(),
        reviewed_by_name: ctx.actor_user_id.and_then(|id| names.get(&id).cloned()),
        reviewed_at: Some(to_vn(stamp)),
    })
}

/// Save "Ngày dự kiến quay lại" (`PUT /patients/:patient_id/expected-return`).
pub async fn save_expected_return(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
    payload: ExpectedReturnUpdate,
) -> DomainResult<ExpectedReturnOut> {
    require(ctx, Permission::CrmActivityWrite)?;

    if payload.date.chars().count() > MAX_EXPECTED_DATE_CHARS
        || payload.reason.chars().count() > MAX_EXPECTED_REASON_CHARS
        || payload.source.chars().count() > MAX_EXPECTED_SOURCE_CHARS
    {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }

    let (day, reason, source) = parse_expected_return(&payload)?;

    let mut tx = db.begin().await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_patient_access(&mut *tx, ctx, patient_id).await?;

    let updated = sqlx::query(
        r#"
        UPDATE clinic.patient
        SET recommendation_at = $1,
            expected_visit_reason = $2,
            expected_visit_source = $3,
            version = version + 1
        WHERE id = $4
          AND clinic_id = $5
          AND version = $6
        "#,
    )
    .bind(day)
    .bind(&reason)
    .bind(&source)
    .bind(patient.id)
    .bind(ctx.clinic_id)
    .bind(patient.version)
    .execute(&mut *tx)
    .await
    .map_err(map_db_err)?;

    if updated.rows_affected() == 0 {
        return Err(version_conflict());
    }

    let day_iso = day.format("%Y-%m-%d").to_string();
    let mut details = JsonObject::new();
    details.insert("recommendation_at".to_string(), json!(&day_iso));
    details.insert("source".to_string(), json!(&source));
    audit::record(
        &mut tx,
        ctx,
        "patient.expected_return_save",
        "patient",
        Some(&patient.id.to_string()),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    Ok(ExpectedReturnOut {
        date: day_iso,
        reason,
        source,
    })
}

/// Add a catalog service to a patient's treatment course (`POST /patients/:patient_id/service-plans`).
pub async fn add_service_plan(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
    payload: ServicePlanCreate,
) -> DomainResult<TreatmentPlanOut> {
    require(ctx, Permission::FinanceWrite)?;

    if !(1..=MAX_PLAN_SESSIONS).contains(&payload.sessions)
        || !(0..=MAX_DISCOUNT_VND).contains(&payload.discount_vnd)
    {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }

    let mut tx = db.begin().await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_patient_access(&mut *tx, ctx, patient_id).await?;

    let service: Option<ServiceBriefRow> = sqlx::query_as(
        r#"
        SELECT id, code, name, active, terms_version
        FROM clinic.service
        WHERE clinic_id = $1
          AND id = $2
        LIMIT 1
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(payload.service_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let service = service.ok_or_else(|| not_found("dịch vụ"))?;
    if !service.active {
        return Err(DomainError::validation_failed(SERVICE_INACTIVE_MESSAGE));
    }

    let terms =
        service_terms_snapshot_tx(&mut *tx, ctx.clinic_id, service.id, Some(service.terms_version))
            .await?;

    let list_price = terms
        .price_vnd
        .checked_mul(i64::from(payload.sessions))
        .ok_or_else(|| DomainError::validation_failed(DISCOUNT_TOO_HIGH_MESSAGE))?;
    if payload.discount_vnd > list_price {
        return Err(DomainError::validation_failed(DISCOUNT_TOO_HIGH_MESSAGE));
    }
    let agreed_price_vnd = list_price - payload.discount_vnd;

    let row: TreatmentPlanRow = sqlx::query_as(
        r#"
        INSERT INTO clinic.treatment_plan (
            clinic_id,
            patient_id,
            doctor_id,
            service_code,
            title,
            total_sessions,
            completed_sessions,
            status,
            unit_price_vnd,
            discount_vnd,
            agreed_price_vnd,
            service_terms_version
        )
        VALUES ($1, $2, $3, $4, $5, $6, 0, $7, $8, $9, $10, $11)
        RETURNING
            id, episode_id, service_code, title, total_sessions, completed_sessions,
            status, goal, doctor_id, version, unit_price_vnd, discount_vnd,
            agreed_price_vnd, service_terms_version
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(patient_id)
    .bind(patient.doctor_id)
    .bind(&service.code)
    .bind(&service.name)
    .bind(payload.sessions)
    .bind(PlanStatus::Active.as_str())
    .bind(terms.price_vnd)
    .bind(payload.discount_vnd)
    .bind(agreed_price_vnd)
    .bind(terms.version_no)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let mut details = JsonObject::new();
    details.insert("patient_id".to_string(), json!(patient_id.to_string()));
    details.insert("service_id".to_string(), json!(service.id.to_string()));
    details.insert("service_code".to_string(), json!(&service.code));
    details.insert("terms_version".to_string(), json!(terms.version_no));
    details.insert("total_sessions".to_string(), json!(payload.sessions));
    details.insert("unit_price_vnd".to_string(), json!(terms.price_vnd));
    details.insert("discount_vnd".to_string(), json!(payload.discount_vnd));
    details.insert("agreed_price_vnd".to_string(), json!(agreed_price_vnd));
    audit::record(
        &mut tx,
        ctx,
        "plan.add_service",
        "treatment_plan",
        Some(&row.id.to_string()),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    Ok(plan_out(&row, plan_money_visible(ctx)))
}

/// Read the "Dịch vụ & tài chính" tab of a patient without clinical records
/// (`GET /patients/:patient_id/finance-tab`).
pub async fn finance_tab(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
) -> DomainResult<PatientFinanceTabOut> {
    require(ctx, Permission::FinanceRead)?;
    require(ctx, Permission::PatientRead)?;

    let mut tx = db.begin().await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_patient_access(&mut *tx, ctx, patient_id).await?;

    let rows: Vec<TreatmentPlanRow> = sqlx::query_as(
        r#"
        SELECT
            id, episode_id, service_code, title, total_sessions, completed_sessions,
            status, goal, doctor_id, version, unit_price_vnd, discount_vnd,
            agreed_price_vnd, service_terms_version
        FROM clinic.treatment_plan
        WHERE clinic_id = $1
          AND patient_id = $2
        ORDER BY created_at DESC, id ASC
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(patient_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let wanted: Vec<Uuid> = [patient.doctor_id, patient.cs_owner_id]
        .into_iter()
        .flatten()
        .collect();
    let names = names_of(&mut *tx, ctx.clinic_id, wanted).await?;
    tx.commit().await.map_err(map_db_err)?;

    let doctor_name = patient.doctor_id.and_then(|id| names.get(&id).cloned());
    let cs_owner_name = patient.cs_owner_id.and_then(|id| names.get(&id).cloned());

    Ok(PatientFinanceTabOut {
        patient: patient.to_out(doctor_name, cs_owner_name)?,
        plans: rows.iter().map(|r| plan_out(r, true)).collect(),
    })
}
