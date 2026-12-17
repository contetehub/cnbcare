//! Clinical photos of the Ảnh trước / sau tab: upload intent, store, confirm, list, and read.
//!
//! 1:1 Rust port of `pema/clinic/actions/media.py`.
//! No image decoding/resizing/analysis; audit details carry ids, stage, MIME type, and size —
//! never a file name.

use chrono::DateTime;
use crm_auth_http::extractors::VALIDATION_FAILED_MESSAGE;
use crm_contracts::common::{JsonObject, VN_TZ};
use crm_contracts::errors::{DomainError, DomainResult, ErrorCode};
use crm_contracts::patient_care::{
    MediaOut, MediaStatus, MediaUploadIntent, MediaUploadTarget, MEDIA_MAX_BYTES, MEDIA_MIME_TYPES,
};
use crm_contracts::{is_role, require, ActionContext, Permission};
use crm_crypto::{expiry_for, matches_signature, sign_upload, verify_upload, MediaStorage};
use crm_db_core::{
    audit, current_media_consent, load_patient_tx, map_db_err, names_of, not_found, now_utc,
    require_clinical_scope, version_conflict, ClinicDb, CLINICIAN_ROLES,
};
use crm_live::{LiveEventType, LivePublisher};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::actions::sessions::{missing_photo_task_key, OPEN_TASK_STATUSES};
use crate::mappers::{media_out, MediaRow};

pub const CONSENT_REQUIRED_MESSAGE: &str =
    "Cần ghi nhận đồng ý hình ảnh của người bệnh trước khi tải ảnh lên.";
pub const BAD_LINK_MESSAGE: &str =
    "Liên kết tải ảnh không hợp lệ hoặc đã hết hạn. Hãy chọn ảnh lại.";

const MEDIA_COLUMNS: &str = "\
    id, clinic_id, patient_id, session_id, stage, region, view, storage_key, \
    mime, size_bytes, sha256, consent_id, status, uploaded_by, created_at, \
    uploaded_at, confirmed_at, version";

struct TaskIdVersion {
    id: Uuid,
    version: i32,
}

impl<'r> FromRow<'r, PgRow> for TaskIdVersion {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            version: row.try_get("version")?,
        })
    }
}

fn uploader_may_continue(ctx: &ActionContext, row: &MediaRow) -> bool {
    row.uploaded_by == ctx.actor_user_id || is_role(ctx, CLINICIAN_ROLES)
}

async fn load_media_tx(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
    media_id: Uuid,
) -> DomainResult<MediaRow> {
    let sql = format!(
        "SELECT {MEDIA_COLUMNS} \
         FROM clinic.media \
         WHERE clinic_id = $1 AND id = $2"
    );
    sqlx::query_as(&sql)
        .bind(clinic_id)
        .bind(media_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| not_found("ảnh"))
}

fn validate_upload_intent(payload: &MediaUploadIntent) -> DomainResult<()> {
    if payload.size_bytes <= 0 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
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

/// Issue a signed, expiring upload target for a clinical photo (`Permission::MediaWrite`).
pub async fn upload_intent(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
    payload: MediaUploadIntent,
    secret: &[u8],
) -> DomainResult<MediaUploadTarget> {
    require(ctx, Permission::MediaWrite)?;
    validate_upload_intent(&payload)?;

    if !MEDIA_MIME_TYPES.contains(&payload.mime.as_str()) {
        return Err(DomainError::validation_failed(
            "Chỉ nhận ảnh PNG, JPEG hoặc WebP.",
        ));
    }
    if payload.size_bytes > MEDIA_MAX_BYTES as i64 {
        return Err(DomainError::new(
            ErrorCode::PayloadTooLarge,
            format!("Ảnh vượt quá {} MB.", MEDIA_MAX_BYTES / (1024 * 1024)),
        ));
    }

    let mut tx = db.begin().await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_clinical_scope(&mut *tx, ctx, patient.id, patient.cs_owner_id).await?;

    let consent = current_media_consent(&mut *tx, ctx.clinic_id, patient_id)
        .await?
        .ok_or_else(|| DomainError::new(ErrorCode::ConsentRequired, CONSENT_REQUIRED_MESSAGE))?;

    if let Some(session_id) = payload.session_id {
        let found: Option<Uuid> = sqlx::query_scalar(
            r#"
            SELECT id
            FROM clinic.treatment_session
            WHERE clinic_id = $1
              AND id = $2
              AND patient_id = $3
            "#,
        )
        .bind(ctx.clinic_id)
        .bind(session_id)
        .bind(patient_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_db_err)?;
        if found.is_none() {
            return Err(DomainError::validation_failed(
                "Buổi điều trị không thuộc người bệnh này.",
            ));
        }
    }

    let media_id = Uuid::new_v4();
    let storage_key = format!("patients/{patient_id}/{media_id}");

    let insert_sql = format!(
        "INSERT INTO clinic.media ( \
            id, clinic_id, patient_id, session_id, stage, region, view, \
            storage_key, mime, size_bytes, consent_id, status, uploaded_by \
         ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13) \
         RETURNING {MEDIA_COLUMNS}"
    );
    let row: MediaRow = sqlx::query_as(&insert_sql)
        .bind(media_id)
        .bind(ctx.clinic_id)
        .bind(patient_id)
        .bind(payload.session_id)
        .bind(payload.stage.as_str())
        .bind(&payload.region)
        .bind(&payload.view)
        .bind(&storage_key)
        .bind(&payload.mime)
        .bind(payload.size_bytes)
        .bind(consent.id)
        .bind(MediaStatus::Pending.as_str())
        .bind(ctx.actor_user_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_db_err)?;

    let stamp = now_utc();
    let expires = expiry_for(stamp);
    let media_id_str = media_id.to_string();
    let signature = sign_upload(
        secret,
        &media_id_str,
        expires,
        row.size_bytes as u64,
        &row.mime,
    );

    let mut details = JsonObject::new();
    details.insert("patient_id".to_string(), json!(patient_id.to_string()));
    details.insert("stage".to_string(), json!(row.stage));
    details.insert("mime".to_string(), json!(row.mime));
    details.insert("size_bytes".to_string(), json!(row.size_bytes));
    details.insert("consent_id".to_string(), json!(consent.id.to_string()));
    audit::record(
        &mut tx,
        ctx,
        "media.upload_intent",
        "media",
        Some(&media_id_str),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;

    let expires_at = DateTime::from_timestamp(expires, 0)
        .ok_or_else(|| DomainError::internal("Không thể tính thời hạn liên kết tải ảnh."))?
        .with_timezone(&VN_TZ);

    Ok(MediaUploadTarget {
        media_id,
        upload_path: format!("/api/v1/media/{media_id}/content?exp={expires}&sig={signature}"),
        method: "PUT".to_string(),
        mime: payload.mime,
        max_bytes: MEDIA_MAX_BYTES as i64,
        expires_at,
    })
}

/// Store raw photo bytes sent to a signed upload path (`Permission::MediaWrite`).
#[allow(clippy::too_many_arguments)]
pub async fn store_content(
    db: &ClinicDb,
    storage: &dyn MediaStorage,
    ctx: &ActionContext,
    media_id: Uuid,
    expires: i64,
    signature: &str,
    data: &[u8],
    secret: &[u8],
) -> DomainResult<MediaOut> {
    require(ctx, Permission::MediaWrite)?;

    let mut tx = db.begin().await?;
    let row = load_media_tx(&mut tx, ctx.clinic_id, media_id).await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, row.patient_id).await?;
    require_clinical_scope(&mut *tx, ctx, patient.id, patient.cs_owner_id).await?;

    if !uploader_may_continue(ctx, &row) {
        return Err(DomainError::forbidden(BAD_LINK_MESSAGE));
    }

    let row_id_str = row.id.to_string();
    if row.size_bytes <= 0
        || !verify_upload(
            secret,
            &row_id_str,
            expires,
            row.size_bytes as u64,
            &row.mime,
            signature,
            now_utc(),
        )
    {
        return Err(DomainError::forbidden(BAD_LINK_MESSAGE));
    }

    if row.status != MediaStatus::Pending.as_str() {
        return Err(DomainError::invalid_state("Ảnh này đã được tải lên."));
    }

    if current_media_consent(&mut *tx, ctx.clinic_id, row.patient_id)
        .await?
        .is_none()
    {
        return Err(DomainError::new(
            ErrorCode::ConsentRequired,
            CONSENT_REQUIRED_MESSAGE,
        ));
    }

    if data.len() as i64 != row.size_bytes {
        return Err(DomainError::validation_failed(
            "Dung lượng ảnh không khớp với khai báo.",
        ));
    }

    let head = &data[..data.len().min(16)];
    if !matches_signature(&row.mime, head) {
        return Err(DomainError::validation_failed(
            "Nội dung tệp không khớp định dạng ảnh đã chọn.",
        ));
    }

    let sha256_hex = hex::encode(Sha256::digest(data));
    let update_sql = format!(
        "UPDATE clinic.media \
         SET sha256 = $1, status = $2, uploaded_at = $3, version = version + 1 \
         WHERE id = $4 AND clinic_id = $5 AND version = $6 \
         RETURNING {MEDIA_COLUMNS}"
    );
    let updated: MediaRow = sqlx::query_as(&update_sql)
        .bind(&sha256_hex)
        .bind(MediaStatus::Uploaded.as_str())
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
    details.insert("mime".to_string(), json!(updated.mime));
    details.insert("size_bytes".to_string(), json!(updated.size_bytes));
    audit::record(
        &mut tx,
        ctx,
        "media.upload",
        "media",
        Some(&row_id_str),
        Some(details),
    )
    .await?;

    // Written last inside the transaction: a DB/audit failure writes no file, and a storage
    // failure rolls the DB row back to `pending`.
    storage.put(&updated.storage_key, data).await.map_err(|err| {
        tracing::error!(error = %err, "media storage put failed");
        DomainError::internal("Không thể lưu tệp ảnh.")
    })?;

    let names = names_of(&mut *tx, ctx.clinic_id, updated.uploaded_by.into_iter()).await?;
    let uploader_name = updated.uploaded_by.and_then(|id| names.get(&id).cloned());
    let out = media_out(&updated, uploader_name, true)?;

    tx.commit().await.map_err(map_db_err)?;

    Ok(out)
}

/// Confirm an uploaded photo, resolving any open missing-photo task on its session
/// (`Permission::MediaWrite`). Emits `LiveEventType::TasksChanged` after commit when resolved.
pub async fn confirm_upload(
    db: &ClinicDb,
    storage: &dyn MediaStorage,
    ctx: &ActionContext,
    media_id: Uuid,
    live: Option<&LivePublisher>,
) -> DomainResult<MediaOut> {
    require(ctx, Permission::MediaWrite)?;

    let mut tx = db.begin().await?;
    let row = load_media_tx(&mut tx, ctx.clinic_id, media_id).await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, row.patient_id).await?;
    require_clinical_scope(&mut *tx, ctx, patient.id, patient.cs_owner_id).await?;

    if !uploader_may_continue(ctx, &row) {
        return Err(DomainError::forbidden(BAD_LINK_MESSAGE));
    }

    let consent = current_media_consent(&mut *tx, ctx.clinic_id, row.patient_id).await?;
    if row.status == MediaStatus::Confirmed.as_str() {
        let names = names_of(&mut *tx, ctx.clinic_id, row.uploaded_by.into_iter()).await?;
        let uploader_name = row.uploaded_by.and_then(|id| names.get(&id).cloned());
        let out = media_out(&row, uploader_name, consent.is_some())?;
        tx.commit().await.map_err(map_db_err)?;
        return Ok(out);
    }

    if row.status != MediaStatus::Uploaded.as_str() {
        return Err(DomainError::invalid_state("Ảnh chưa được tải lên xong."));
    }
    if consent.is_none() {
        return Err(DomainError::new(
            ErrorCode::ConsentRequired,
            CONSENT_REQUIRED_MESSAGE,
        ));
    }

    let exists = storage.exists(&row.storage_key).await.unwrap_or(false);
    if !exists {
        return Err(DomainError::invalid_state(
            "Không tìm thấy tệp ảnh đã tải lên. Hãy tải lại.",
        ));
    }

    let now = now_utc();
    let update_sql = format!(
        "UPDATE clinic.media \
         SET status = $1, confirmed_at = $2, version = version + 1 \
         WHERE id = $3 AND clinic_id = $4 AND version = $5 \
         RETURNING {MEDIA_COLUMNS}"
    );
    let updated: MediaRow = sqlx::query_as(&update_sql)
        .bind(MediaStatus::Confirmed.as_str())
        .bind(now)
        .bind(row.id)
        .bind(ctx.clinic_id)
        .bind(row.version)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_db_err)?
        .ok_or_else(version_conflict)?;

    let mut resolved = false;
    if let Some(session_id) = updated.session_id {
        let task_key = missing_photo_task_key(session_id);
        let open_task: Option<TaskIdVersion> = sqlx::query_as(
            r#"
            SELECT id, version
            FROM clinic.crm_task
            WHERE clinic_id = $1
              AND task_key = $2
              AND status = ANY($3)
            LIMIT 1
            "#,
        )
        .bind(ctx.clinic_id)
        .bind(&task_key)
        .bind(OPEN_TASK_STATUSES)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_db_err)?;

        if let Some(task) = open_task {
            let res = sqlx::query(
                r#"
                UPDATE clinic.crm_task
                SET status = 'resolved',
                    resolved_at = $1,
                    resolution = 'Đã bổ sung ảnh mốc.',
                    version = version + 1
                WHERE id = $2
                  AND clinic_id = $3
                  AND version = $4
                "#,
            )
            .bind(now)
            .bind(task.id)
            .bind(ctx.clinic_id)
            .bind(task.version)
            .execute(&mut *tx)
            .await
            .map_err(map_db_err)?;
            if res.rows_affected() == 0 {
                return Err(version_conflict());
            }
            resolved = true;
        }
    }

    let mut details = JsonObject::new();
    details.insert(
        "patient_id".to_string(),
        json!(updated.patient_id.to_string()),
    );
    details.insert(
        "missing_photo_task_resolved".to_string(),
        json!(resolved),
    );
    let row_id_str = updated.id.to_string();
    audit::record(
        &mut tx,
        ctx,
        "media.confirm",
        "media",
        Some(&row_id_str),
        Some(details),
    )
    .await?;

    let names = names_of(&mut *tx, ctx.clinic_id, updated.uploaded_by.into_iter()).await?;
    let uploader_name = updated.uploaded_by.and_then(|id| names.get(&id).cloned());
    let out = media_out(&updated, uploader_name, true)?;

    tx.commit().await.map_err(map_db_err)?;

    if resolved {
        if let Some(publisher) = live {
            publisher.emit(LiveEventType::TasksChanged, None);
        }
    }

    Ok(out)
}

/// List non-pending clinical photos of a patient, optionally filtered by `session_id`
/// (`Permission::MediaRead`, clinical-scoped).
pub async fn list_media(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
    session_id: Option<Uuid>,
) -> DomainResult<Vec<MediaOut>> {
    require(ctx, Permission::MediaRead)?;

    let mut tx = db.begin().await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_clinical_scope(&mut *tx, ctx, patient.id, patient.cs_owner_id).await?;

    let sql = format!(
        "SELECT {MEDIA_COLUMNS} \
         FROM clinic.media \
         WHERE clinic_id = $1 \
           AND patient_id = $2 \
           AND status <> $3 \
           AND ($4::uuid IS NULL OR session_id = $4) \
         ORDER BY created_at ASC, id ASC"
    );
    let rows: Vec<MediaRow> = sqlx::query_as(&sql)
        .bind(ctx.clinic_id)
        .bind(patient_id)
        .bind(MediaStatus::Pending.as_str())
        .bind(session_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_db_err)?;

    let active = current_media_consent(&mut *tx, ctx.clinic_id, patient_id)
        .await?
        .is_some();
    let names = names_of(
        &mut *tx,
        ctx.clinic_id,
        rows.iter().filter_map(|r| r.uploaded_by),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;

    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        let uploader_name = row.uploaded_by.and_then(|id| names.get(&id).cloned());
        out.push(media_out(row, uploader_name, active)?);
    }
    Ok(out)
}

/// Read the raw bytes and MIME type of a stored clinical photo (`Permission::MediaRead`).
/// Every read is audited. Non-clinicians require an active media consent.
pub async fn read_content(
    db: &ClinicDb,
    storage: &dyn MediaStorage,
    ctx: &ActionContext,
    media_id: Uuid,
) -> DomainResult<(Vec<u8>, String)> {
    require(ctx, Permission::MediaRead)?;

    let mut tx = db.begin().await?;
    let row = load_media_tx(&mut tx, ctx.clinic_id, media_id).await?;
    if row.status == MediaStatus::Pending.as_str() {
        return Err(not_found("ảnh"));
    }

    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, row.patient_id).await?;
    require_clinical_scope(&mut *tx, ctx, patient.id, patient.cs_owner_id).await?;

    if !is_role(ctx, CLINICIAN_ROLES)
        && current_media_consent(&mut *tx, ctx.clinic_id, row.patient_id)
            .await?
            .is_none()
    {
        return Err(DomainError::new(
            ErrorCode::ConsentRequired,
            "Người bệnh chưa đồng ý hoặc đã rút đồng ý hình ảnh.",
        ));
    }

    let data = storage
        .get(&row.storage_key)
        .await
        .map_err(|_| not_found("tệp ảnh"))?;

    let mut details = JsonObject::new();
    details.insert("patient_id".to_string(), json!(row.patient_id.to_string()));
    let row_id_str = row.id.to_string();
    audit::record(
        &mut tx,
        ctx,
        "media.read",
        "media",
        Some(&row_id_str),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;

    Ok((data, row.mime))
}
