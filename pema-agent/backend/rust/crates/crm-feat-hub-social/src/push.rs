//! `POST /hub/crm-push-photo`: read a clinical photo from `clinic.media` + `state.media_storage`,
//! push photo + optional caption (2-step) via `POST /internal/v1/push-photo`, and record the
//! history row in `clinic.hub_photo_push`.

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use crm_auth_http::CrmHttpState;
use crm_contracts::common::JsonObject;
use crm_contracts::errors::{DomainError, ErrorCode};
use crm_contracts::patient_care::MediaStatus;
use crm_contracts::ActionContext;
use crm_db_core::{
    audit, current_media_consent, load_patient_tx, map_db_err, not_found, require_clinical_scope,
    ClinicDb,
};
use crm_hub_types::{PemaHubPushInput, PemaHubPushResult};
use serde_json::json;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, Row};
use uuid::Uuid;

use crate::connector::{self, ConnectorPushPhotoReq};
use crate::error::{HubSocialError, SocialResult};
use crate::link::{validate_account_key, validate_thread_id, PushDbRow};
use crate::rbac;

const MAX_CAPTION_CHARS: usize = 2000;
const ALLOWED_PURPOSES: &[&str] = &["after", "before", "clinical"];

struct MediaLookupRow {
    id: Uuid,
    patient_id: Uuid,
    storage_key: String,
    mime: String,
    status: String,
}

impl<'r> FromRow<'r, PgRow> for MediaLookupRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            patient_id: row.try_get("patient_id")?,
            storage_key: row.try_get("storage_key")?,
            mime: row.try_get("mime")?,
            status: row.try_get("status")?,
        })
    }
}

fn extension_for_mime(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/webp" => "webp",
        _ => "jpg",
    }
}

fn normalize_push_status(raw: &str, ok: bool) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "sent" => "sent",
        "saved" => "saved",
        "failed" | "error" => "failed",
        _ if ok => "unknown",
        _ => "failed",
    }
}

/// `POST /hub/crm-push-photo`
pub async fn push_photo(
    state: CrmHttpState,
    ctx: ActionContext,
    input: PemaHubPushInput,
) -> SocialResult<PemaHubPushResult> {
    rbac::require_crm_push_photo(&ctx)?;

    if !input.confirm {
        return Err(HubSocialError::invalid(
            "Cần xác nhận trước khi gửi ảnh ra ngoài hồ sơ.",
        ));
    }

    let account_key = validate_account_key(&input.account_key)?;
    let thread_id = validate_thread_id(&input.thread_id)?;
    let patient_id = Uuid::parse_str(input.patient_id.trim())
        .map_err(|_| HubSocialError::invalid("Mã bệnh nhân không hợp lệ."))?;
    let media_id = Uuid::parse_str(input.media_id.trim())
        .map_err(|_| HubSocialError::invalid("Mã ảnh không hợp lệ."))?;

    let caption = input
        .caption
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if let Some(ref text) = caption {
        if text.chars().count() > MAX_CAPTION_CHARS {
            return Err(HubSocialError::invalid("Lời nhắn kèm ảnh quá dài."));
        }
    }

    let purpose = match input
        .purpose
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => None,
        Some(p) if ALLOWED_PURPOSES.contains(&p) => Some(p.to_string()),
        Some(_) => return Err(HubSocialError::invalid("Loại ảnh không hợp lệ.")),
    };

    // Run inside a dedicated task so a client disconnect mid-push still records the final status
    // in `clinic.hub_photo_push`.
    tokio::spawn(async move {
        execute_push(
            &state,
            &ctx,
            account_key,
            thread_id,
            patient_id,
            media_id,
            caption,
            purpose,
        )
        .await
    })
    .await
    .map_err(|err| {
        tracing::error!(error = %err, "hub photo push task stopped");
        HubSocialError::bad_gateway(
            "Chưa rõ kết quả gửi ảnh. Kiểm tra hội thoại trước khi gửi lại.",
        )
    })?
}

#[allow(clippy::too_many_arguments)]
async fn execute_push(
    state: &CrmHttpState,
    ctx: &ActionContext,
    account_key: String,
    thread_id: String,
    patient_id: Uuid,
    media_id: Uuid,
    caption: Option<String>,
    purpose: Option<String>,
) -> SocialResult<PemaHubPushResult> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut tx = db.begin().await?;

    let patient = load_patient_tx(&mut *tx, state.clinic_id, patient_id).await?;
    require_clinical_scope(&mut *tx, ctx, patient.id, patient.cs_owner_id).await?;

    // Pushing a photo outside the clinic always requires an active media consent.
    if current_media_consent(&mut *tx, state.clinic_id, patient_id)
        .await?
        .is_none()
    {
        return Err(DomainError::new(
            ErrorCode::ConsentRequired,
            "Người bệnh chưa đồng ý hoặc đã rút đồng ý hình ảnh.",
        )
        .into());
    }

    // Destination conversation must be explicitly linked to this patient.
    let link_exists: Option<Uuid> = sqlx::query_scalar(
        "SELECT id \
         FROM clinic.hub_crm_link \
         WHERE clinic_id = $1 AND account_key = $2 AND thread_id = $3 AND patient_id = $4 \
         LIMIT 1",
    )
    .bind(state.clinic_id)
    .bind(&account_key)
    .bind(&thread_id)
    .bind(patient_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    if link_exists.is_none() {
        return Err(HubSocialError::invalid(
            "Hội thoại này chưa được liên kết với hồ sơ bệnh nhân.",
        ));
    }

    let media: MediaLookupRow = sqlx::query_as(
        "SELECT id, patient_id, storage_key, mime, status \
         FROM clinic.media \
         WHERE clinic_id = $1 AND id = $2 AND patient_id = $3",
    )
    .bind(state.clinic_id)
    .bind(media_id)
    .bind(patient_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?
    .ok_or_else(|| not_found("ảnh"))?;

    if media.status == MediaStatus::Pending.as_str() {
        return Err(not_found("ảnh").into());
    }

    let raw_bytes = state
        .media_storage
        .get(&media.storage_key)
        .await
        .map_err(|_| not_found("tệp ảnh"))?;

    // Commit the `sending` row + audit entry before leaving the server.
    let push_id: Uuid = sqlx::query_scalar(
        "INSERT INTO clinic.hub_photo_push ( \
             clinic_id, account_key, thread_id, patient_id, media_id, caption, purpose, status \
         ) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'sending') \
         RETURNING id",
    )
    .bind(state.clinic_id)
    .bind(&account_key)
    .bind(&thread_id)
    .bind(patient_id)
    .bind(media.id)
    .bind(&caption)
    .bind(&purpose)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let mut details = JsonObject::new();
    details.insert("patient_id".to_string(), json!(media.patient_id.to_string()));
    details.insert("media_id".to_string(), json!(media.id.to_string()));
    details.insert("account_key".to_string(), json!(&account_key));
    details.insert("thread_id".to_string(), json!(&thread_id));
    details.insert("has_caption".to_string(), json!(caption.is_some()));
    if let Some(ref p) = purpose {
        details.insert("purpose".to_string(), json!(p));
    }
    audit::record(
        &mut tx,
        ctx,
        "media.hub_push",
        "hub_photo_push",
        Some(&push_id.to_string()),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;

    let req = ConnectorPushPhotoReq {
        account_key: account_key.clone(),
        thread_id: thread_id.clone(),
        request_id: Some(push_id.to_string()),
        media_id: Some(media.id.to_string()),
        patient_id: Some(patient_id.to_string()),
        file_name: Some(format!("{}.{}", media.id, extension_for_mime(&media.mime))),
        mime: media.mime,
        data_base64: BASE64_STANDARD.encode(&raw_bytes),
        caption,
        purpose,
    };

    match connector::post_push_photo(&state.settings, &req).await {
        Ok(resp) => {
            if let Some(ref caption_err) = resp.caption_error {
                tracing::warn!(
                    push_id = %push_id,
                    account_key = %account_key,
                    caption_error = %caption_err,
                    "photo pushed but caption delivery reported an error"
                );
            }
            let final_status = normalize_push_status(&resp.status, resp.ok);
            let msg_id = resp
                .message_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let photo_id = resp
                .media_ref
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);

            let row: PushDbRow = sqlx::query_as(
                "UPDATE clinic.hub_photo_push \
                 SET status = $3, \
                     pema_message_id = $4, \
                     pema_photo_id = $5, \
                     pushed_at = now() \
                 WHERE clinic_id = $1 AND id = $2 \
                 RETURNING id, account_key, thread_id, patient_id, media_id, caption, purpose, \
                           status, pushed_at, pema_message_id, pema_photo_id",
            )
            .bind(state.clinic_id)
            .bind(push_id)
            .bind(final_status)
            .bind(&msg_id)
            .bind(&photo_id)
            .fetch_one(&state.pool)
            .await
            .map_err(map_db_err)?;

            Ok(PemaHubPushResult {
                ok: true,
                push: row.into_wire(),
            })
        }
        Err(err) => {
            // 4xx refusal from connector means the photo was not sent; 5xx/transport is unknown.
            let recorded_status = if err.status().is_client_error() {
                "failed"
            } else {
                "unknown"
            };
            let _ = sqlx::query(
                "UPDATE clinic.hub_photo_push \
                 SET status = $3 \
                 WHERE clinic_id = $1 AND id = $2",
            )
            .bind(state.clinic_id)
            .bind(push_id)
            .bind(recorded_status)
            .execute(&state.pool)
            .await;
            Err(err)
        }
    }
}
