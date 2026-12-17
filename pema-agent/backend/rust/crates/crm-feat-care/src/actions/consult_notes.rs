//! Consultation notes of the Tư vấn tab: list, draft, and approve.
//!
//! 1:1 Rust port of `pema/clinic/actions/consult_notes.py`.
//! Audit details carry ids only — never clinical text (`source_text`, `body`).

use crm_auth_http::extractors::VALIDATION_FAILED_MESSAGE;
use crm_contracts::common::{JsonObject, VN_TZ};
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::patient_care::{
    ConsultNoteApprove, ConsultNoteDraftCreate, ConsultNoteOut, ConsultNoteStatus,
};
use crm_contracts::{require, ActionContext, Permission};
use crm_db_core::{
    audit, check_version, is_unique_violation, load_patient_tx, map_db_err, names_of, not_found,
    now_utc, require_clinical_scope, require_patient_access, version_conflict, ClinicDb,
};
use serde_json::json;
use uuid::Uuid;

use crate::mappers::{note_out, ConsultNoteRow};

pub const EMPTY_INPUT_MESSAGE: &str = "Hãy nhập vài ý chính trước.";
pub const EMPTY_DRAFT_MESSAGE: &str = "Bản nháp không được để trống.";
pub const DRAFT_CLOSING: &str = "Đáp ứng cần được đối chiếu với ảnh mốc và phản hồi của người bệnh. Kế hoạch tiếp theo cần bác sĩ xác nhận.";

const NOTE_COLUMNS: &str = "\
    id, clinic_id, patient_id, status, source_text, body, \
    created_by, approved_by, approved_at, created_at, version";

/// Build the structured draft template:
/// `Bản nháp ghi chú · <dd/mm/YYYY>: <points> <DRAFT_CLOSING>`.
pub fn compose_draft(input_text: &str, today_label: &str) -> String {
    format!(
        "Bản nháp ghi chú · {today_label}: {} {DRAFT_CLOSING}",
        input_text.trim()
    )
}

fn date_label() -> String {
    now_utc().with_timezone(&VN_TZ).format("%d/%m/%Y").to_string()
}

/// List all consultation notes (drafts and approved) of one patient (`Permission::SessionRead`).
pub async fn list_notes(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
) -> DomainResult<Vec<ConsultNoteOut>> {
    require(ctx, Permission::SessionRead)?;

    let mut tx = db.begin().await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_clinical_scope(&mut *tx, ctx, patient.id, patient.cs_owner_id).await?;

    let sql = format!(
        "SELECT {NOTE_COLUMNS} \
         FROM clinic.consult_note \
         WHERE clinic_id = $1 AND patient_id = $2 \
         ORDER BY created_at DESC, id ASC"
    );
    let rows: Vec<ConsultNoteRow> = sqlx::query_as(&sql)
        .bind(ctx.clinic_id)
        .bind(patient_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_db_err)?;

    let user_ids: Vec<Uuid> = rows
        .iter()
        .flat_map(|r| [r.created_by, r.approved_by])
        .flatten()
        .collect();
    let names = names_of(&mut *tx, ctx.clinic_id, user_ids).await?;

    let patient_id_str = patient_id.to_string();
    audit::record(
        &mut tx,
        ctx,
        "consult_note.list",
        "patient",
        Some(&patient_id_str),
        None,
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;

    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        let created_by_name = row.created_by.and_then(|id| names.get(&id).cloned());
        let approved_by_name = row.approved_by.and_then(|id| names.get(&id).cloned());
        out.push(note_out(row, created_by_name, approved_by_name)?);
    }
    Ok(out)
}

/// Compose a consultation draft from key points, replacing any existing open draft of the patient
/// (`Permission::SessionWrite`, doctor-scoped).
pub async fn create_draft(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
    payload: ConsultNoteDraftCreate,
) -> DomainResult<ConsultNoteOut> {
    require(ctx, Permission::SessionWrite)?;

    let input_len = payload.input_text.chars().count();
    if input_len == 0 || input_len > 2000 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    let points = payload.input_text.trim();
    if points.is_empty() {
        return Err(DomainError::validation_failed(EMPTY_INPUT_MESSAGE));
    }

    let mut tx = db.begin().await?;
    load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_patient_access(&mut *tx, ctx, patient_id).await?;

    let body = compose_draft(points, &date_label());

    let select_sql = format!(
        "SELECT {NOTE_COLUMNS} \
         FROM clinic.consult_note \
         WHERE clinic_id = $1 AND patient_id = $2 AND status = $3 \
         LIMIT 1"
    );
    let existing: Option<ConsultNoteRow> = sqlx::query_as(&select_sql)
        .bind(ctx.clinic_id)
        .bind(patient_id)
        .bind(ConsultNoteStatus::Draft.as_str())
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_db_err)?;

    let (row, replaced) = match existing {
        None => {
            let insert_sql = format!(
                "INSERT INTO clinic.consult_note ( \
                    clinic_id, patient_id, status, source_text, body, created_by \
                 ) VALUES ($1, $2, $3, $4, $5, $6) \
                 RETURNING {NOTE_COLUMNS}"
            );
            let inserted: ConsultNoteRow = sqlx::query_as(&insert_sql)
                .bind(ctx.clinic_id)
                .bind(patient_id)
                .bind(ConsultNoteStatus::Draft.as_str())
                .bind(points)
                .bind(&body)
                .bind(ctx.actor_user_id)
                .fetch_one(&mut *tx)
                .await
                .map_err(|err| {
                    if is_unique_violation(&err) {
                        version_conflict()
                    } else {
                        map_db_err(err)
                    }
                })?;
            (inserted, false)
        }
        Some(draft) => {
            let updated = if draft.source_text != points || draft.body != body {
                let update_sql = format!(
                    "UPDATE clinic.consult_note \
                     SET source_text = $1, body = $2, version = version + 1 \
                     WHERE id = $3 AND clinic_id = $4 AND version = $5 \
                     RETURNING {NOTE_COLUMNS}"
                );
                sqlx::query_as(&update_sql)
                    .bind(points)
                    .bind(&body)
                    .bind(draft.id)
                    .bind(ctx.clinic_id)
                    .bind(draft.version)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(map_db_err)?
                    .ok_or_else(version_conflict)?
            } else {
                draft
            };
            (updated, true)
        }
    };

    let mut details = JsonObject::new();
    details.insert("patient_id".to_string(), json!(patient_id.to_string()));
    details.insert("replaced_draft".to_string(), json!(replaced));
    let row_id = row.id.to_string();
    audit::record(
        &mut tx,
        ctx,
        "consult_note.draft",
        "consult_note",
        Some(&row_id),
        Some(details),
    )
    .await?;

    let names = names_of(
        &mut *tx,
        ctx.clinic_id,
        [row.created_by, row.approved_by].into_iter().flatten(),
    )
    .await?;
    let created_by_name = row.created_by.and_then(|id| names.get(&id).cloned());
    let approved_by_name = row.approved_by.and_then(|id| names.get(&id).cloned());
    let out = note_out(&row, created_by_name, approved_by_name)?;

    tx.commit().await.map_err(map_db_err)?;

    Ok(out)
}

/// Approve a consultation note draft into Patient 360 (`Permission::SessionWrite`, doctor-scoped).
pub async fn approve_note(
    db: &ClinicDb,
    ctx: &ActionContext,
    note_id: Uuid,
    payload: ConsultNoteApprove,
) -> DomainResult<ConsultNoteOut> {
    require(ctx, Permission::SessionWrite)?;

    if let Some(ref body) = payload.body {
        if body.chars().count() > 4000 {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }

    let mut tx = db.begin().await?;
    let select_sql = format!(
        "SELECT {NOTE_COLUMNS} \
         FROM clinic.consult_note \
         WHERE clinic_id = $1 AND id = $2"
    );
    let row: ConsultNoteRow = sqlx::query_as(&select_sql)
        .bind(ctx.clinic_id)
        .bind(note_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| not_found("ghi chú tư vấn"))?;

    require_patient_access(&mut *tx, ctx, row.patient_id).await?;
    check_version(row.version, payload.version)?;

    if row.status != ConsultNoteStatus::Draft.as_str() {
        return Err(DomainError::invalid_state("Ghi chú này đã được duyệt."));
    }

    let body = payload.body.as_deref().unwrap_or(&row.body).trim();
    if body.is_empty() {
        return Err(DomainError::validation_failed(EMPTY_DRAFT_MESSAGE));
    }

    let update_sql = format!(
        "UPDATE clinic.consult_note \
         SET body = $1, status = $2, approved_by = $3, approved_at = $4, version = version + 1 \
         WHERE id = $5 AND clinic_id = $6 AND version = $7 \
         RETURNING {NOTE_COLUMNS}"
    );
    let updated: ConsultNoteRow = sqlx::query_as(&update_sql)
        .bind(body)
        .bind(ConsultNoteStatus::Approved.as_str())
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
        "consult_note.approve",
        "consult_note",
        Some(&row_id),
        Some(details),
    )
    .await?;

    let names = names_of(
        &mut *tx,
        ctx.clinic_id,
        [updated.created_by, updated.approved_by]
            .into_iter()
            .flatten(),
    )
    .await?;
    let created_by_name = updated.created_by.and_then(|id| names.get(&id).cloned());
    let approved_by_name = updated.approved_by.and_then(|id| names.get(&id).cloned());
    let out = note_out(&updated, created_by_name, approved_by_name)?;

    tx.commit().await.map_err(map_db_err)?;

    Ok(out)
}
