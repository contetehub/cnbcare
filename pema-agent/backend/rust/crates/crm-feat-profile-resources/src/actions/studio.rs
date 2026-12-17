//! Before / After Studio read model (`GET /studio/:patient_id`).
//!
//! 1:1 Rust port of `pema/clinic/actions/studio.py`.

use crm_contracts::catalog::{StudioOut, StudioPhotoOut};
use crm_contracts::common::JsonObject;
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::patients::ConsentKind;
use crm_contracts::{require, ActionContext, Permission};
use crm_db_core::{audit, load_patient_tx, map_db_err, require_patient_access, ClinicDb};
use serde_json::json;
use uuid::Uuid;

/// The three canonical views of the before/after studio; the first one is the default.
pub const VIEWS: [&str; 3] = ["Chính diện", "Má trái", "Má phải"];
const LIVE_PLAN_STATUSES: &[&str] = &["planned", "active"];

/// Load the before/after studio read model for one patient (`GET /studio/:patient_id`).
pub async fn get_studio(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
    view: Option<&str>,
) -> DomainResult<StudioOut> {
    require(ctx, Permission::PatientRead360)?;

    let chosen = view.filter(|v| !v.is_empty()).unwrap_or(VIEWS[0]);
    if !VIEWS.contains(&chosen) {
        return Err(DomainError::validation_failed("Góc ảnh không hợp lệ."));
    }

    let mut tx = db.begin().await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_patient_access(&mut *tx, ctx, patient_id).await?;

    let concern: Option<String> = sqlx::query_scalar(
        r#"
        SELECT title
        FROM clinic.treatment_plan
        WHERE clinic_id = $1
          AND patient_id = $2
          AND status = ANY($3)
        ORDER BY title ASC, id ASC
        LIMIT 1
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(patient_id)
    .bind(LIVE_PLAN_STATUSES)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let newest_media_consent: Option<bool> = sqlx::query_scalar(
        r#"
        SELECT granted
        FROM clinic.consent
        WHERE clinic_id = $1
          AND patient_id = $2
          AND kind = $3
        ORDER BY created_at DESC, id DESC
        LIMIT 1
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(patient_id)
    .bind(ConsentKind::Media.as_str())
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let media_consent = newest_media_consent.unwrap_or(false);
    let photos: Vec<StudioPhotoOut> = Vec::new();

    let mut details = JsonObject::new();
    details.insert("view".to_string(), json!(chosen));
    details.insert("photos".to_string(), json!(photos.len()));
    audit::record(
        &mut tx,
        ctx,
        "studio.view",
        "patient",
        Some(&patient_id.to_string()),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;

    Ok(StudioOut {
        patient_id: patient.id,
        patient_code: patient.code,
        patient_name: patient.full_name,
        concern,
        view: chosen.to_string(),
        views: VIEWS.iter().map(|v| (*v).to_string()).collect(),
        media_consent,
        photos,
    })
}
