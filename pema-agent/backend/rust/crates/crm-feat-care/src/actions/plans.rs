//! Treatment plans of the Kế hoạch tab: list, create, edit, service-plan creation, and finance tab.
//!
//! 1:1 Rust port of `pema/clinic/actions/plans.py`.
//! Audit details carry ids, codes, amounts, and the NAMES of changed fields — never `title` or `goal`.

use crm_auth_http::extractors::VALIDATION_FAILED_MESSAGE;
use crm_contracts::common::JsonObject;
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::patient_care::{PlanCreate, PlanStatus, PlanUpdate, MAX_PLAN_SESSIONS};
use crm_contracts::patient_profile::{PatientFinanceTabOut, ServicePlanCreate};
use crm_contracts::patients::TreatmentPlanOut;
use crm_contracts::{is_role, require, ActionContext, Permission};
use crm_db_core::{
    audit, check_version, load_patient_tx, map_db_err, names_of, not_found,
    require_patient_access, service_terms_snapshot_tx, version_conflict, ClinicDb, CLINICIAN_ROLES,
};
use serde_json::json;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, Row};
use uuid::Uuid;

use crate::mappers::{plan_money_visible, plan_out, TreatmentPlanRow};

pub const TOTAL_BELOW_DONE_MESSAGE: &str = "Tổng số buổi không được thấp hơn số buổi đã hoàn tất.";
pub const DISCOUNT_TOO_HIGH_MESSAGE: &str =
    "Giảm giá không được vượt quá giá niêm yết của liệu trình.";
pub const SERVICE_INACTIVE_MESSAGE: &str = "Dịch vụ đã ngừng dùng, chưa thể thêm vào liệu trình.";

const MAX_DISCOUNT_VND: i64 = 10_000_000_000;

const PLAN_COLUMNS: &str = "\
    id, clinic_id, patient_id, episode_id, doctor_id, service_code, title, \
    total_sessions, completed_sessions, status, goal, version, \
    unit_price_vnd, discount_vnd, agreed_price_vnd, service_terms_version";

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

fn validate_plan_create(payload: &PlanCreate) -> DomainResult<()> {
    let title_len = payload.title.chars().count();
    let code_len = payload.service_code.chars().count();
    if title_len == 0
        || title_len > 120
        || code_len == 0
        || code_len > 60
        || !(1..=MAX_PLAN_SESSIONS).contains(&payload.total_sessions)
    {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    if let Some(ref goal) = payload.goal {
        if goal.chars().count() > 500 {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    Ok(())
}

fn validate_plan_update(payload: &PlanUpdate) -> DomainResult<()> {
    if let Some(ref title) = payload.title {
        let len = title.chars().count();
        if len == 0 || len > 120 {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    if let Some(total) = payload.total_sessions {
        if !(1..=MAX_PLAN_SESSIONS).contains(&total) {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    if let Some(Some(ref goal)) = payload.goal {
        if goal.chars().count() > 500 {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    Ok(())
}

fn validate_service_plan_create(payload: &ServicePlanCreate) -> DomainResult<()> {
    if !(1..=MAX_PLAN_SESSIONS).contains(&payload.sessions)
        || !(0..=MAX_DISCOUNT_VND).contains(&payload.discount_vnd)
    {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    Ok(())
}

/// List all treatment plans of one patient (`Permission::PatientRead360`, doctor-scoped).
pub async fn list_plans(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
) -> DomainResult<Vec<TreatmentPlanOut>> {
    require(ctx, Permission::PatientRead360)?;

    let mut tx = db.begin().await?;
    load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_patient_access(&mut *tx, ctx, patient_id).await?;

    let sql = format!(
        "SELECT {PLAN_COLUMNS} \
         FROM clinic.treatment_plan \
         WHERE clinic_id = $1 AND patient_id = $2 \
         ORDER BY created_at DESC, id ASC"
    );
    let rows: Vec<TreatmentPlanRow> = sqlx::query_as(&sql)
        .bind(ctx.clinic_id)
        .bind(patient_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_db_err)?;

    tx.commit().await.map_err(map_db_err)?;

    let money = plan_money_visible(ctx);
    Ok(rows.iter().map(|row| plan_out(row, money)).collect())
}

/// Create a treatment plan for one patient (`Permission::SessionWrite`, doctor-scoped).
pub async fn create_plan(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
    payload: PlanCreate,
) -> DomainResult<TreatmentPlanOut> {
    require(ctx, Permission::SessionWrite)?;
    validate_plan_create(&payload)?;

    let mut tx = db.begin().await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_patient_access(&mut *tx, ctx, patient_id).await?;

    if let Some(episode_id) = payload.episode_id {
        let found: Option<Uuid> = sqlx::query_scalar(
            r#"
            SELECT id
            FROM clinic.episode
            WHERE clinic_id = $1
              AND id = $2
              AND patient_id = $3
            "#,
        )
        .bind(ctx.clinic_id)
        .bind(episode_id)
        .bind(patient_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_db_err)?;
        if found.is_none() {
            return Err(DomainError::validation_failed(
                "Đợt điều trị không thuộc người bệnh này.",
            ));
        }
    }

    let doctor_id = if is_role(ctx, CLINICIAN_ROLES) {
        ctx.actor_user_id
    } else {
        patient.doctor_id
    };

    let sql = format!(
        "INSERT INTO clinic.treatment_plan ( \
            clinic_id, patient_id, episode_id, doctor_id, service_code, \
            title, goal, total_sessions, completed_sessions, status \
         ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 0, $9) \
         RETURNING {PLAN_COLUMNS}"
    );
    let row: TreatmentPlanRow = sqlx::query_as(&sql)
        .bind(ctx.clinic_id)
        .bind(patient_id)
        .bind(payload.episode_id)
        .bind(doctor_id)
        .bind(&payload.service_code)
        .bind(&payload.title)
        .bind(&payload.goal)
        .bind(payload.total_sessions)
        .bind(PlanStatus::Active.as_str())
        .fetch_one(&mut *tx)
        .await
        .map_err(map_db_err)?;

    let mut details = JsonObject::new();
    details.insert("patient_id".to_string(), json!(patient_id.to_string()));
    details.insert("service_code".to_string(), json!(row.service_code));
    details.insert("total_sessions".to_string(), json!(row.total_sessions));
    let row_id = row.id.to_string();
    audit::record(
        &mut tx,
        ctx,
        "plan.create",
        "treatment_plan",
        Some(&row_id),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;

    Ok(plan_out(&row, plan_money_visible(ctx)))
}

/// Edit a treatment plan with optimistic locking (`Permission::SessionWrite`, doctor-scoped).
pub async fn update_plan(
    db: &ClinicDb,
    ctx: &ActionContext,
    plan_id: Uuid,
    payload: PlanUpdate,
) -> DomainResult<TreatmentPlanOut> {
    require(ctx, Permission::SessionWrite)?;
    validate_plan_update(&payload)?;

    let mut tx = db.begin().await?;
    let select_sql = format!(
        "SELECT {PLAN_COLUMNS} \
         FROM clinic.treatment_plan \
         WHERE clinic_id = $1 AND id = $2"
    );
    let row: TreatmentPlanRow = sqlx::query_as(&select_sql)
        .bind(ctx.clinic_id)
        .bind(plan_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| not_found("kế hoạch"))?;

    require_patient_access(&mut *tx, ctx, row.patient_id).await?;
    check_version(row.version, payload.version)?;

    let mut next_title = row.title.clone();
    let mut next_goal = row.goal.clone();
    let mut next_total_sessions = row.total_sessions;
    let mut next_status = row.status.clone();

    let mut changed: Vec<&'static str> = Vec::new();
    let mut total_sessions_changed = false;

    if let Some(title) = payload.title {
        next_title = title;
        changed.push("title");
    }
    if let Some(goal) = payload.goal {
        next_goal = goal;
        changed.push("goal");
    }
    if let Some(total_sessions) = payload.total_sessions {
        if total_sessions < row.completed_sessions {
            return Err(DomainError::validation_failed(TOTAL_BELOW_DONE_MESSAGE));
        }
        next_total_sessions = total_sessions;
        changed.push("total_sessions");
        total_sessions_changed = true;
    }
    if let Some(status) = payload.status {
        next_status = status.as_str().to_string();
        changed.push("status");
    } else if total_sessions_changed {
        // The plan follows its counter: all sessions done closes it, raising the total opens it again.
        if row.completed_sessions >= next_total_sessions
            && matches!(next_status.as_str(), "planned" | "active")
        {
            next_status = PlanStatus::Completed.as_str().to_string();
            changed.push("status");
        } else if row.completed_sessions < next_total_sessions
            && next_status == PlanStatus::Completed.as_str()
        {
            next_status = PlanStatus::Active.as_str().to_string();
            changed.push("status");
        }
    }

    let dirty = next_title != row.title
        || next_goal != row.goal
        || next_total_sessions != row.total_sessions
        || next_status != row.status;

    let updated = if dirty {
        let update_sql = format!(
            "UPDATE clinic.treatment_plan \
             SET title = $1, goal = $2, total_sessions = $3, status = $4, version = version + 1 \
             WHERE id = $5 AND clinic_id = $6 AND version = $7 \
             RETURNING {PLAN_COLUMNS}"
        );
        let maybe_row: Option<TreatmentPlanRow> = sqlx::query_as(&update_sql)
            .bind(&next_title)
            .bind(&next_goal)
            .bind(next_total_sessions)
            .bind(&next_status)
            .bind(row.id)
            .bind(ctx.clinic_id)
            .bind(row.version)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_db_err)?;
        maybe_row.ok_or_else(version_conflict)?
    } else {
        row
    };

    let mut details = JsonObject::new();
    details.insert(
        "patient_id".to_string(),
        json!(updated.patient_id.to_string()),
    );
    details.insert("changed_fields".to_string(), json!(changed));
    let row_id = updated.id.to_string();
    audit::record(
        &mut tx,
        ctx,
        "plan.update",
        "treatment_plan",
        Some(&row_id),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;

    Ok(plan_out(&updated, plan_money_visible(ctx)))
}

/// "Thêm dịch vụ vào liệu trình": create a plan of `sessions` sessions of one catalog service
/// with the current catalog terms snapshot fixed on the plan (`Permission::FinanceWrite`).
pub async fn add_service_plan(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
    payload: ServicePlanCreate,
) -> DomainResult<TreatmentPlanOut> {
    require(ctx, Permission::FinanceWrite)?;
    validate_service_plan_create(&payload)?;

    let mut tx = db.begin().await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_patient_access(&mut *tx, ctx, patient_id).await?;

    let service: ServiceBriefRow = sqlx::query_as(
        r#"
        SELECT id, code, name, active, terms_version
        FROM clinic.service
        WHERE clinic_id = $1
          AND id = $2
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(payload.service_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?
    .ok_or_else(|| not_found("dịch vụ"))?;

    if !service.active {
        return Err(DomainError::validation_failed(SERVICE_INACTIVE_MESSAGE));
    }

    let terms =
        service_terms_snapshot_tx(&mut *tx, ctx.clinic_id, service.id, Some(service.terms_version))
            .await?;

    let list_price = terms
        .price_vnd
        .checked_mul(i64::from(payload.sessions))
        .ok_or_else(|| DomainError::validation_failed(VALIDATION_FAILED_MESSAGE))?;

    if payload.discount_vnd > list_price {
        return Err(DomainError::validation_failed(DISCOUNT_TOO_HIGH_MESSAGE));
    }

    let agreed_price = list_price - payload.discount_vnd;

    let sql = format!(
        "INSERT INTO clinic.treatment_plan ( \
            clinic_id, patient_id, doctor_id, service_code, title, \
            total_sessions, completed_sessions, status, \
            unit_price_vnd, discount_vnd, agreed_price_vnd, service_terms_version \
         ) VALUES ($1, $2, $3, $4, $5, $6, 0, $7, $8, $9, $10, $11) \
         RETURNING {PLAN_COLUMNS}"
    );
    let row: TreatmentPlanRow = sqlx::query_as(&sql)
        .bind(ctx.clinic_id)
        .bind(patient_id)
        .bind(patient.doctor_id)
        .bind(&service.code)
        .bind(&service.name)
        .bind(payload.sessions)
        .bind(PlanStatus::Active.as_str())
        .bind(terms.price_vnd)
        .bind(payload.discount_vnd)
        .bind(agreed_price)
        .bind(terms.version_no)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_db_err)?;

    let mut details = JsonObject::new();
    details.insert("patient_id".to_string(), json!(patient_id.to_string()));
    details.insert("service_id".to_string(), json!(service.id.to_string()));
    details.insert("service_code".to_string(), json!(service.code));
    details.insert("terms_version".to_string(), json!(terms.version_no));
    details.insert("total_sessions".to_string(), json!(payload.sessions));
    details.insert("unit_price_vnd".to_string(), json!(terms.price_vnd));
    details.insert("discount_vnd".to_string(), json!(payload.discount_vnd));
    details.insert("agreed_price_vnd".to_string(), json!(row.agreed_price_vnd));
    let row_id = row.id.to_string();
    audit::record(
        &mut tx,
        ctx,
        "plan.add_service",
        "treatment_plan",
        Some(&row_id),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;

    Ok(plan_out(&row, plan_money_visible(ctx)))
}

/// The "Dịch vụ & tài chính" tab for callers who read finance without Patient 360 (accountant):
/// patient identity + courses with fixed prices, no clinical records (`finance.read` + `patient.read`).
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

    let sql = format!(
        "SELECT {PLAN_COLUMNS} \
         FROM clinic.treatment_plan \
         WHERE clinic_id = $1 AND patient_id = $2 \
         ORDER BY created_at DESC, id ASC"
    );
    let rows: Vec<TreatmentPlanRow> = sqlx::query_as(&sql)
        .bind(ctx.clinic_id)
        .bind(patient_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_db_err)?;

    let names = names_of(
        &mut *tx,
        ctx.clinic_id,
        [patient.doctor_id, patient.cs_owner_id]
            .into_iter()
            .flatten(),
    )
    .await?;
    let doctor_name = patient.doctor_id.and_then(|id| names.get(&id).cloned());
    let cs_owner_name = patient.cs_owner_id.and_then(|id| names.get(&id).cloned());
    let patient_out = patient.to_out(doctor_name, cs_owner_name)?;

    tx.commit().await.map_err(map_db_err)?;

    Ok(PatientFinanceTabOut {
        patient: patient_out,
        plans: rows.iter().map(|row| plan_out(row, true)).collect(),
    })
}
