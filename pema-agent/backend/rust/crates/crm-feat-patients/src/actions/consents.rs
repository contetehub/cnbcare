//! Patient consent history (`pema/clinic/actions/consents.py`).
//!
//! `clinic.consent` is an append-only history: the newest row of a kind is the current consent.
//! Revoking `marketing` consent also sets `patient.marketing_opt_out = true` (granting it again
//! does NOT clear the flag; staff do that explicitly via `PATCH /patients/:id`).
//! Recording `messaging` consent enqueues a `person.changed` outbox event only when
//! `settings.agent_events_enabled()` is true (boundary invariant L3).

use crm_auth_http::extractors::VALIDATION_FAILED_MESSAGE;
use crm_contracts::common::JsonObject;
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::patients::{ConsentCreate, ConsentKind, ConsentOut};
use crm_contracts::{require, ActionContext, Permission, Settings};
use crm_db_core::{
    audit, enqueue_person_event_tx, load_patient_tx, map_db_err, now_utc, require_patient_access,
    version_conflict, ClinicDb,
};
use serde_json::json;
use uuid::Uuid;

use crate::mappers::{consent_out, ConsentRow};

/// List all consent history entries of a patient, newest first (`Permission::ConsentRead`).
pub async fn list_consents(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
) -> DomainResult<Vec<ConsentOut>> {
    require(ctx, Permission::ConsentRead)?;

    let mut tx = db.begin().await?;
    load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_patient_access(&mut *tx, ctx, patient_id).await?;

    let rows: Vec<ConsentRow> = sqlx::query_as(
        r#"
        SELECT id, kind, granted, granted_at, revoked_at, source, created_at
        FROM clinic.consent
        WHERE clinic_id = $1
          AND patient_id = $2
        ORDER BY created_at DESC, id DESC
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(patient_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    tx.commit().await.map_err(map_db_err)?;

    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        out.push(consent_out(row)?);
    }
    Ok(out)
}

/// Append a consent grant or revocation (`Permission::ConsentWrite`).
///
/// Returns `(ConsentOut, enqueued_agent_events)` so callers can wake the outbound agent-events
/// worker after commit when `enqueued_agent_events > 0` (L3).
pub async fn record_consent(
    db: &ClinicDb,
    settings: &Settings,
    ctx: &ActionContext,
    patient_id: Uuid,
    payload: ConsentCreate,
) -> DomainResult<(ConsentOut, usize)> {
    require(ctx, Permission::ConsentWrite)?;

    if let Some(ref source) = payload.source {
        if source.chars().count() > 60 {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }

    let mut tx = db.begin().await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_patient_access(&mut *tx, ctx, patient_id).await?;

    let stamp = now_utc();
    let granted_at = payload.granted.then_some(stamp);
    let revoked_at = (!payload.granted).then_some(stamp);

    let row: ConsentRow = sqlx::query_as(
        r#"
        INSERT INTO clinic.consent (
            clinic_id,
            patient_id,
            kind,
            granted,
            granted_at,
            revoked_at,
            source,
            recorded_by
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        RETURNING id, kind, granted, granted_at, revoked_at, source, created_at
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(patient_id)
    .bind(payload.kind.as_str())
    .bind(payload.granted)
    .bind(granted_at)
    .bind(revoked_at)
    .bind(&payload.source)
    .bind(ctx.actor_user_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let mut opted_out = false;
    if payload.kind == ConsentKind::Marketing && !payload.granted && !patient.marketing_opt_out {
        let updated = sqlx::query(
            r#"
            UPDATE clinic.patient
            SET marketing_opt_out = TRUE,
                version = version + 1
            WHERE id = $1
              AND clinic_id = $2
              AND version = $3
            "#,
        )
        .bind(patient.id)
        .bind(ctx.clinic_id)
        .bind(patient.version)
        .execute(&mut *tx)
        .await
        .map_err(map_db_err)?;

        if updated.rows_affected() == 0 {
            return Err(version_conflict());
        }
        opted_out = true;
    }

    let mut details = JsonObject::new();
    details.insert("patient_id".to_string(), json!(patient_id.to_string()));
    details.insert("kind".to_string(), json!(payload.kind.as_str()));
    details.insert("granted".to_string(), json!(payload.granted));
    details.insert("marketing_opt_out_set".to_string(), json!(opted_out));

    let row_id_str = row.id.to_string();
    audit::record(
        &mut tx,
        ctx,
        "consent.record",
        "consent",
        Some(&row_id_str),
        Some(details),
    )
    .await?;

    // L3: only write outbound agent_event when PEMA_AGENT_EVENTS_URL is configured.
    let enqueued = if payload.kind == ConsentKind::Messaging && settings.agent_events_enabled() {
        enqueue_person_event_tx(&mut tx, settings, ctx, patient_id, Some(payload.granted)).await?
    } else {
        0
    };

    tx.commit().await.map_err(map_db_err)?;
    Ok((consent_out(&row)?, enqueued))
}
