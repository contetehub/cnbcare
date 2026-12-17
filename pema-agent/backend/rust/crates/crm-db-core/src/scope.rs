//! Record-level doctor scope: what patients a doctor may open.
//!
//! 1:1 Rust port of `pema/clinic/actions/_scope.py`.
//! Doctors only open patients they own (`patient.doctor_id`) or are scheduled for (an active
//! appointment not in `FREE_STATUSES`: `cancelled` / `missed`). Every other role sees the whole
//! clinic.

use crm_contracts::common::JsonObject;
use crm_contracts::errors::{DomainError, DomainResult, ErrorCode};
use crm_contracts::{is_doctor_scoped, ActionContext};
use crm_domain::appointments::FREE_STATUSES;
use sqlx::PgExecutor;
use uuid::Uuid;

use crate::common::map_db_err;

pub const DOCTOR_SCOPE_DENIED_MESSAGE: &str = "Hồ sơ này không thuộc bác sĩ phụ trách.";

/// Appointment statuses that no longer hold a slot (`cancelled`, `missed`).
pub const FREE_APPOINTMENT_STATUSES: [&str; 2] = [
    FREE_STATUSES[0].as_str(),
    FREE_STATUSES[1].as_str(),
];

/// Returns `true` when the caller is a `doctor` subject to record-level patient scoping.
pub fn is_doctor_restricted(ctx: &ActionContext) -> bool {
    is_doctor_scoped(ctx) && ctx.actor_user_id.is_some()
}

/// Returns the doctor's user id when record-level scoping applies, or `None` for clinic-wide roles.
pub fn doctor_scope_user_id(ctx: &ActionContext) -> Option<Uuid> {
    if is_doctor_restricted(ctx) {
        ctx.actor_user_id
    } else {
        None
    }
}

/// Returns `true` when `ctx` may open `patient_id` under doctor record-level scoping.
///
/// Non-doctor roles always return `true` (clinic ownership / 404 is checked separately).
pub async fn can_open_patient<'e, E>(
    executor: E,
    ctx: &ActionContext,
    patient_id: Uuid,
) -> DomainResult<bool>
where
    E: PgExecutor<'e>,
{
    let Some(doctor_id) = doctor_scope_user_id(ctx) else {
        return Ok(true);
    };

    let found: Option<Uuid> = sqlx::query_scalar(
        r#"
        SELECT p.id
        FROM clinic.patient p
        WHERE p.id = $1
          AND p.clinic_id = $2
          AND (
              p.doctor_id = $3
              OR EXISTS (
                  SELECT 1
                  FROM clinic.appointment a
                  WHERE a.clinic_id = p.clinic_id
                    AND a.patient_id = p.id
                    AND a.doctor_id = $3
                    AND NOT (a.status = ANY($4))
              )
          )
        LIMIT 1
        "#,
    )
    .bind(patient_id)
    .bind(ctx.clinic_id)
    .bind(doctor_id)
    .bind(&FREE_APPOINTMENT_STATUSES[..])
    .fetch_optional(executor)
    .await
    .map_err(map_db_err)?;

    Ok(found.is_some())
}

/// Return 403 `"Hồ sơ này không thuộc bác sĩ phụ trách."` (`details: {"scope": "doctor"}`) when a
/// doctor reaches for a patient record outside their scope.
pub async fn require_patient_access<'e, E>(
    executor: E,
    ctx: &ActionContext,
    patient_id: Uuid,
) -> DomainResult<()>
where
    E: PgExecutor<'e>,
{
    if !can_open_patient(executor, ctx, patient_id).await? {
        let mut details = JsonObject::new();
        details.insert("scope".to_string(), serde_json::json!("doctor"));
        return Err(DomainError::with_details(
            ErrorCode::Forbidden,
            DOCTOR_SCOPE_DENIED_MESSAGE,
            details,
        ));
    }
    Ok(())
}
