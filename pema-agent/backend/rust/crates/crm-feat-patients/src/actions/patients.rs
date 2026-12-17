//! Patients: search, get, create, and update (`pema/clinic/actions/patients.py`).
//!
//! Rules:
//! - `patient.read` for list and get; a doctor only sees own or scheduled patients (`doctor_scope_user_id`);
//! - `patient.write` for create and update, with optimistic locking on `version`;
//! - audit details carry ids and the NAMES of changed fields, never PII values.

use chrono::{Duration, TimeZone, Utc};
use crm_auth_http::extractors::VALIDATION_FAILED_MESSAGE;
use crm_contracts::appointments::AppointmentStatus;
use crm_contracts::common::{JsonObject, Page, VN_TZ};
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::patient_profile::PatientListView;
use crm_contracts::patients::{PatientCreate, PatientOut, PatientUpdate};
use crm_contracts::{require, ActionContext, Permission, Role};
use crm_db_core::{
    audit, check_version, doctor_scope_user_id, escape_like, is_unique_violation,
    load_assignable_user_tx, load_patient_tx, map_db_err, names_of, next_patient_code_tx,
    require_patient_access, today_vn, version_conflict, ClinicDb, PatientRow,
    FREE_APPOINTMENT_STATUSES,
};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{Acquire, FromRow, PgExecutor, Postgres, QueryBuilder, Row};
use uuid::Uuid;

use crate::mappers::patient_out;

pub const DOCTOR_ROLES: &[Role] = &[Role::Doctor, Role::Owner];
pub const CS_OWNER_ROLES: &[Role] = &[Role::CsStaff, Role::Manager, Role::Owner];
pub const CODE_RETRIES: usize = 5;
/// "Tái khám tuần này": an appointment from today to seven days ahead.
pub const NEXT_VISIT_DAYS: i64 = 7;
pub const LIVE_PLAN_STATUSES: &[&str] = &["planned", "active"];
pub const NOT_A_VISIT_STATUSES: &[&str] = &[
    FREE_APPOINTMENT_STATUSES[0],
    FREE_APPOINTMENT_STATUSES[1],
    AppointmentStatus::Completed.as_str(),
];

const DUPLICATE_CODE_MESSAGE: &str = "Mã bệnh nhân đã tồn tại.";
const CODE_GEN_FAILED_MESSAGE: &str = "Không tạo được mã bệnh nhân. Vui lòng thử lại.";

/// Filter parameters for [`list_patients`].
#[derive(Debug, Clone)]
pub struct ListPatientsFilter {
    pub q: Option<String>,
    pub doctor_id: Option<Uuid>,
    pub cs_owner_id: Option<Uuid>,
    pub view: PatientListView,
    pub limit: i64,
    pub offset: i64,
}

impl Default for ListPatientsFilter {
    fn default() -> Self {
        Self {
            q: None,
            doctor_id: None,
            cs_owner_id: None,
            view: PatientListView::All,
            limit: 50,
            offset: 0,
        }
    }
}

struct PatientListRow {
    patient: PatientRow,
    doctor_name: Option<String>,
    cs_owner_name: Option<String>,
}

impl<'r> FromRow<'r, PgRow> for PatientListRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        let patient = PatientRow::from_row(row)?;
        let doctor_name = row.try_get("doctor_name")?;
        let cs_owner_name = row.try_get("cs_owner_name")?;
        Ok(Self {
            patient,
            doctor_name,
            cs_owner_name,
        })
    }
}

/// Resolve `doctor_name` and `cs_owner_name` for a [`PatientRow`] and convert to [`PatientOut`].
pub async fn patient_to_out<'e, E>(
    executor: E,
    clinic_id: Uuid,
    row: &PatientRow,
) -> DomainResult<PatientOut>
where
    E: PgExecutor<'e>,
{
    let wanted: Vec<Uuid> = [row.doctor_id, row.cs_owner_id]
        .into_iter()
        .flatten()
        .collect();
    let names = names_of(executor, clinic_id, wanted).await?;
    let doctor_name = row.doctor_id.and_then(|id| names.get(&id).cloned());
    let cs_owner_name = row.cs_owner_id.and_then(|id| names.get(&id).cloned());
    patient_out(row, doctor_name, cs_owner_name)
}

async fn check_assignee<'e, E>(
    executor: E,
    ctx: &ActionContext,
    user_id: Uuid,
    roles: &[Role],
    label: &str,
) -> DomainResult<()>
where
    E: PgExecutor<'e>,
{
    let msg = format!("Người phụ trách ({label}) không hợp lệ.");
    load_assignable_user_tx(executor, ctx, user_id, Some(roles), Some(&msg)).await?;
    Ok(())
}

fn push_patient_filters<'a>(
    qb: &mut QueryBuilder<'a, Postgres>,
    ctx: &ActionContext,
    filter: &'a ListPatientsFilter,
    q_lower: &'a Option<String>,
    q_raw: &'a Option<String>,
) {
    qb.push(" WHERE p.clinic_id = ");
    qb.push_bind(ctx.clinic_id);

    if let Some(me) = doctor_scope_user_id(ctx) {
        qb.push(
            " AND (p.doctor_id = ",
        );
        qb.push_bind(me);
        qb.push(
            " OR EXISTS (SELECT 1 FROM clinic.appointment a \
             WHERE a.clinic_id = p.clinic_id \
               AND a.patient_id = p.id \
               AND a.doctor_id = ",
        );
        qb.push_bind(me);
        qb.push(" AND NOT (a.status = ANY(");
        qb.push_bind(&FREE_APPOINTMENT_STATUSES[..]);
        qb.push("))))");
    }

    if let Some(doctor_id) = filter.doctor_id {
        qb.push(" AND p.doctor_id = ");
        qb.push_bind(doctor_id);
    }

    if let Some(cs_owner_id) = filter.cs_owner_id {
        qb.push(" AND p.cs_owner_id = ");
        qb.push_bind(cs_owner_id);
    }

    match filter.view {
        PatientListView::All => {}
        PatientListView::Active => {
            qb.push(
                " AND EXISTS (SELECT 1 FROM clinic.treatment_plan tp \
                 WHERE tp.clinic_id = p.clinic_id \
                   AND tp.patient_id = p.id \
                   AND tp.status = ANY(",
            );
            qb.push_bind(LIVE_PLAN_STATUSES);
            qb.push(") AND tp.completed_sessions < tp.total_sessions)");
        }
        PatientListView::Next => {
            let today = today_vn();
            let start_vn = VN_TZ
                .from_local_datetime(&today.and_hms_opt(0, 0, 0).expect("valid midnight"))
                .single()
                .expect("fixed +07:00 offset is unambiguous");
            let start_utc = start_vn.with_timezone(&Utc);
            let end_utc = start_utc + Duration::days(NEXT_VISIT_DAYS + 1);
            qb.push(
                " AND EXISTS (SELECT 1 FROM clinic.appointment a \
                 WHERE a.clinic_id = p.clinic_id \
                   AND a.patient_id = p.id \
                   AND NOT (a.status = ANY(",
            );
            qb.push_bind(NOT_A_VISIT_STATUSES);
            qb.push(")) AND a.starts_at >= ");
            qb.push_bind(start_utc);
            qb.push(" AND a.starts_at < ");
            qb.push_bind(end_utc);
            qb.push(")");
        }
        PatientListView::Alerts => {
            qb.push(" AND COALESCE(cardinality(p.alerts), 0) > 0");
        }
    }

    if let (Some(pat_lower), Some(pat_raw)) = (q_lower.as_deref(), q_raw.as_deref()) {
        qb.push(" AND (LOWER(p.full_name) LIKE ");
        qb.push_bind(pat_lower);
        qb.push(" ESCAPE '\\' OR LOWER(p.code) LIKE ");
        qb.push_bind(pat_lower);
        qb.push(" ESCAPE '\\' OR p.phone LIKE ");
        qb.push_bind(pat_raw);
        qb.push(" ESCAPE '\\')");
    }
}

/// Paginated search across patients of the clinic (`Permission::PatientRead`).
pub async fn list_patients(
    db: &ClinicDb,
    ctx: &ActionContext,
    filter: &ListPatientsFilter,
) -> DomainResult<Page<PatientOut>> {
    require(ctx, Permission::PatientRead)?;

    if !(1..=200).contains(&filter.limit) || filter.offset < 0 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    if let Some(ref q) = filter.q {
        if q.chars().count() > 120 {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }

    let q_non_empty = filter.q.as_deref().filter(|s| !s.is_empty());
    let q_lower = q_non_empty.map(|s| format!("%{}%", escape_like(&s.to_lowercase())));
    let q_raw = q_non_empty.map(|s| format!("%{}%", escape_like(s)));

    let mut tx = db.begin().await?;

    let mut count_qb: QueryBuilder<'_, Postgres> =
        QueryBuilder::new("SELECT COUNT(*) FROM clinic.patient p");
    push_patient_filters(&mut count_qb, ctx, filter, &q_lower, &q_raw);
    let total: i64 = count_qb
        .build_query_scalar()
        .fetch_one(&mut *tx)
        .await
        .map_err(map_db_err)?;

    let mut list_qb: QueryBuilder<'_, Postgres> = QueryBuilder::new(
        "SELECT \
            p.id, p.clinic_id, p.code, p.full_name, p.phone, p.birth_date, p.gender, \
            p.doctor_id, p.cs_owner_id, p.marketing_opt_out, p.first_contact_at, p.source, \
            p.recommendation_at, p.expected_visit_source, p.expected_visit_reason, \
            p.reactivated_at, p.last_contact_at, p.latest_outcome, p.next_action_at, \
            p.next_action_type, p.version, p.created_at, p.updated_at, \
            p.last_protocol_session_id, p.alerts, \
            d.display_name AS doctor_name, \
            c.display_name AS cs_owner_name \
         FROM clinic.patient p \
         LEFT JOIN clinic.user_account d \
           ON d.id = p.doctor_id AND d.clinic_id = p.clinic_id \
         LEFT JOIN clinic.user_account c \
           ON c.id = p.cs_owner_id AND c.clinic_id = p.clinic_id",
    );
    push_patient_filters(&mut list_qb, ctx, filter, &q_lower, &q_raw);
    list_qb.push(" ORDER BY LOWER(p.full_name), p.code LIMIT ");
    list_qb.push_bind(filter.limit);
    list_qb.push(" OFFSET ");
    list_qb.push_bind(filter.offset);

    let rows: Vec<PatientListRow> = list_qb
        .build_query_as()
        .fetch_all(&mut *tx)
        .await
        .map_err(map_db_err)?;

    tx.commit().await.map_err(map_db_err)?;

    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(patient_out(&row.patient, row.doctor_name, row.cs_owner_name)?);
    }

    Ok(Page::new(items, total, filter.limit, filter.offset))
}

/// Fetch one patient identity record (`Permission::PatientRead`, doctor-scoped).
pub async fn get_patient(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
) -> DomainResult<PatientOut> {
    require(ctx, Permission::PatientRead)?;
    let mut tx = db.begin().await?;
    let row = load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_patient_access(&mut *tx, ctx, patient_id).await?;
    let out = patient_to_out(&mut *tx, ctx.clinic_id, &row).await?;
    tx.commit().await.map_err(map_db_err)?;
    Ok(out)
}

fn validate_create(payload: &PatientCreate) -> DomainResult<()> {
    let name_len = payload.full_name.chars().count();
    if name_len == 0 || name_len > 120 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    if let Some(ref code) = payload.code {
        if code.chars().count() > 32 {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    if let Some(ref phone) = payload.phone {
        if phone.chars().count() > 20 {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    if let Some(ref source) = payload.source {
        if source.chars().count() > 60 {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    Ok(())
}

/// Create a patient record with auto-generated sequential code (`P001`..) when omitted,
/// assignee validation, and PII-free audit logging (`Permission::PatientWrite`).
pub async fn create_patient(
    db: &ClinicDb,
    ctx: &ActionContext,
    payload: PatientCreate,
) -> DomainResult<PatientOut> {
    require(ctx, Permission::PatientWrite)?;
    validate_create(&payload)?;

    let today = today_vn();
    let explicit_code = payload.code.as_deref().filter(|s| !s.is_empty());

    let mut tx = db.begin().await?;
    if let Some(doctor_id) = payload.doctor_id {
        check_assignee(&mut *tx, ctx, doctor_id, DOCTOR_ROLES, "bác sĩ").await?;
    }
    if let Some(cs_owner_id) = payload.cs_owner_id {
        check_assignee(&mut *tx, ctx, cs_owner_id, CS_OWNER_ROLES, "CSKH").await?;
    }

    let mut created: Option<PatientRow> = None;
    for _ in 0..CODE_RETRIES {
        let code = match explicit_code {
            Some(c) => c.to_string(),
            None => next_patient_code_tx(&mut *tx, ctx.clinic_id).await?,
        };

        let mut sp = tx.begin().await.map_err(map_db_err)?;
        let inserted: Result<PatientRow, sqlx::Error> = sqlx::query_as(
            r#"
            INSERT INTO clinic.patient (
                clinic_id,
                code,
                full_name,
                phone,
                birth_date,
                gender,
                doctor_id,
                cs_owner_id,
                first_contact_at,
                source
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            RETURNING
                id, clinic_id, code, full_name, phone, birth_date, gender,
                doctor_id, cs_owner_id, marketing_opt_out, first_contact_at, source,
                recommendation_at, expected_visit_source, expected_visit_reason,
                reactivated_at, last_contact_at, latest_outcome, next_action_at,
                next_action_type, version, created_at, updated_at,
                last_protocol_session_id, alerts
            "#,
        )
        .bind(ctx.clinic_id)
        .bind(&code)
        .bind(&payload.full_name)
        .bind(&payload.phone)
        .bind(payload.birth_date)
        .bind(payload.gender.as_str())
        .bind(payload.doctor_id)
        .bind(payload.cs_owner_id)
        .bind(today)
        .bind(&payload.source)
        .fetch_one(&mut *sp)
        .await;

        match inserted {
            Ok(row) => {
                sp.commit().await.map_err(map_db_err)?;
                created = Some(row);
                break;
            }
            Err(err) if is_unique_violation(&err) => {
                sp.rollback().await.map_err(map_db_err)?;
                if explicit_code.is_some() {
                    return Err(DomainError::validation_failed(DUPLICATE_CODE_MESSAGE));
                }
                continue;
            }
            Err(err) => {
                let _ = sp.rollback().await;
                return Err(map_db_err(err));
            }
        }
    }

    let row = created.ok_or_else(|| DomainError::internal(CODE_GEN_FAILED_MESSAGE))?;

    let mut details = JsonObject::new();
    details.insert("code".to_string(), json!(row.code));
    if let Some(doctor_id) = row.doctor_id {
        details.insert("doctor_id_to".to_string(), json!(doctor_id.to_string()));
    }
    if let Some(cs_owner_id) = row.cs_owner_id {
        details.insert("cs_owner_id_to".to_string(), json!(cs_owner_id.to_string()));
    }
    let row_id_str = row.id.to_string();
    audit::record(
        &mut tx,
        ctx,
        "patient.create",
        "patient",
        Some(&row_id_str),
        Some(details),
    )
    .await?;

    let out = patient_to_out(&mut *tx, ctx.clinic_id, &row).await?;
    tx.commit().await.map_err(map_db_err)?;
    Ok(out)
}

fn validate_update(payload: &PatientUpdate) -> DomainResult<()> {
    if let Some(ref name) = payload.full_name {
        let len = name.chars().count();
        if len == 0 || len > 120 {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    if let Some(Some(ref phone)) = payload.phone {
        if phone.chars().count() > 20 {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    Ok(())
}

/// Update a patient record with optimistic locking on `version`, assignee validation,
/// and PII-free audit details (`Permission::PatientWrite`).
pub async fn update_patient(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
    payload: PatientUpdate,
) -> DomainResult<PatientOut> {
    require(ctx, Permission::PatientWrite)?;
    validate_update(&payload)?;

    let mut tx = db.begin().await?;
    let row = load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    check_version(row.version, payload.version)?;

    let doctor_before = row.doctor_id;
    let cs_owner_before = row.cs_owner_id;

    // Validate assignees BEFORE touching the row so unknown ids produce 422 instead of FK 500.
    if let Some(Some(doctor_id)) = payload.doctor_id {
        check_assignee(&mut *tx, ctx, doctor_id, DOCTOR_ROLES, "bác sĩ").await?;
    }
    if let Some(Some(cs_owner_id)) = payload.cs_owner_id {
        check_assignee(&mut *tx, ctx, cs_owner_id, CS_OWNER_ROLES, "CSKH").await?;
    }

    let mut next_phone = row.phone.clone();
    let mut next_birth_date = row.birth_date;
    let mut next_doctor_id = row.doctor_id;
    let mut next_cs_owner_id = row.cs_owner_id;
    let mut next_full_name = row.full_name.clone();
    let mut next_gender = row.gender.clone();
    let mut next_marketing_opt_out = row.marketing_opt_out;

    let mut changed: Vec<&'static str> = Vec::new();
    if let Some(v) = payload.phone {
        next_phone = v;
        changed.push("phone");
    }
    if let Some(v) = payload.birth_date {
        next_birth_date = v;
        changed.push("birth_date");
    }
    if let Some(v) = payload.doctor_id {
        next_doctor_id = v;
        changed.push("doctor_id");
    }
    if let Some(v) = payload.cs_owner_id {
        next_cs_owner_id = v;
        changed.push("cs_owner_id");
    }
    if let Some(v) = payload.full_name {
        next_full_name = v;
        changed.push("full_name");
    }
    if let Some(v) = payload.gender {
        next_gender = v.as_str().to_string();
        changed.push("gender");
    }
    if let Some(v) = payload.marketing_opt_out {
        next_marketing_opt_out = v;
        changed.push("marketing_opt_out");
    }

    let dirty = next_phone != row.phone
        || next_birth_date != row.birth_date
        || next_doctor_id != row.doctor_id
        || next_cs_owner_id != row.cs_owner_id
        || next_full_name != row.full_name
        || next_gender != row.gender
        || next_marketing_opt_out != row.marketing_opt_out;

    let updated = if dirty {
        let maybe_updated: Option<PatientRow> = sqlx::query_as(
            r#"
            UPDATE clinic.patient
            SET phone = $1,
                birth_date = $2,
                doctor_id = $3,
                cs_owner_id = $4,
                full_name = $5,
                gender = $6,
                marketing_opt_out = $7,
                version = version + 1
            WHERE id = $8
              AND clinic_id = $9
              AND version = $10
            RETURNING
                id, clinic_id, code, full_name, phone, birth_date, gender,
                doctor_id, cs_owner_id, marketing_opt_out, first_contact_at, source,
                recommendation_at, expected_visit_source, expected_visit_reason,
                reactivated_at, last_contact_at, latest_outcome, next_action_at,
                next_action_type, version, created_at, updated_at,
                last_protocol_session_id, alerts
            "#,
        )
        .bind(&next_phone)
        .bind(next_birth_date)
        .bind(next_doctor_id)
        .bind(next_cs_owner_id)
        .bind(&next_full_name)
        .bind(&next_gender)
        .bind(next_marketing_opt_out)
        .bind(row.id)
        .bind(ctx.clinic_id)
        .bind(row.version)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_db_err)?;

        maybe_updated.ok_or_else(version_conflict)?
    } else {
        row
    };

    let mut details = JsonObject::new();
    details.insert("changed_fields".to_string(), json!(changed));
    if updated.doctor_id != doctor_before {
        details.insert("doctor_id_from".to_string(), uuid_json(doctor_before));
        details.insert("doctor_id_to".to_string(), uuid_json(updated.doctor_id));
    }
    if updated.cs_owner_id != cs_owner_before {
        details.insert("cs_owner_id_from".to_string(), uuid_json(cs_owner_before));
        details.insert("cs_owner_id_to".to_string(), uuid_json(updated.cs_owner_id));
    }

    let row_id_str = updated.id.to_string();
    audit::record(
        &mut tx,
        ctx,
        "patient.update",
        "patient",
        Some(&row_id_str),
        Some(details),
    )
    .await?;

    let out = patient_to_out(&mut *tx, ctx.clinic_id, &updated).await?;
    tx.commit().await.map_err(map_db_err)?;
    Ok(out)
}

fn uuid_json(value: Option<Uuid>) -> Value {
    match value {
        Some(id) => Value::String(id.to_string()),
        None => Value::Null,
    }
}
