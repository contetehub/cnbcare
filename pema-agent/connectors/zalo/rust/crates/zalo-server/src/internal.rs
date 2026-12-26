//! Internal gateway API routes (`/internal/v1/*`) secured by a constant-time
//! `X-Internal-Secret` check for standalone/headless integrations.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, Request, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tracing::info;
use zalo_channels::channel_name;
use zalo_crypto_store::Config;
use zalo_domain::{
    split_reply, write_shared_media_bytes, OutboundMessage, MAX_SHARED_MEDIA_BYTES, PROACTIVE,
    SHARED_UPLOADS_DIR, THREAD_GROUP, THREAD_USER,
};

use crate::callback::{OutboundAttachment, SendAttachmentBody, SendBody, Sender};
use crate::service::ZaloService;

const INTERNAL_SECRET_HEADER: &str = "x-internal-secret";
const FILENAME_HEADER: &str = "x-filename";
const DEFAULT_UPLOAD_FILENAME: &str = "upload.bin";
const DEFAULT_EVENTS_LIMIT: usize = 50;
const MAX_EVENTS_LIMIT: usize = 200;
const MAX_ATTACHMENTS: usize = 5;

/// Writes the one log line of a `/send` request when it is dropped, whatever the outcome (also when
/// the caller goes away halfway). Never holds the text, file names or error details.
struct SendLog {
    account: String,
    target: String,
    kind: &'static str,
    result: &'static str,
    status: Option<StatusCode>,
}

impl SendLog {
    fn finish(&mut self, status: StatusCode) {
        self.status = Some(status);
        if !status.is_success() {
            self.result = "failed";
        }
    }
}

impl Drop for SendLog {
    fn drop(&mut self) {
        info!(
            account = ?self.account,
            target_id = ?self.target,
            kind = self.kind,
            result = self.result,
            status = self.status.map(|s| s.as_u16()),
            "internal send"
        );
    }
}

static INTERNAL_DELIVERY_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
struct InternalState {
    config: Config,
    service: ZaloService,
    sender: Sender,
}

fn constant_time_eq(expected: &[u8], provided: &[u8]) -> bool {
    if expected.is_empty() || provided.is_empty() {
        return false;
    }
    let expected_hash = Sha256::digest(expected);
    let provided_hash = Sha256::digest(provided);
    let mut diff: u8 = 0;
    for (a, b) in expected_hash.iter().zip(provided_hash.iter()) {
        diff |= a ^ b;
    }
    diff == 0 && expected.len() == provided.len()
}

fn error_response(status: StatusCode, message: &str) -> Response {
    (
        status,
        Json(json!({
            "ok": false,
            "error": message,
        })),
    )
        .into_response()
}

fn unauthorized() -> Response {
    error_response(StatusCode::UNAUTHORIZED, "unauthorized")
}

fn generate_delivery_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = INTERNAL_DELIVERY_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("internal-{nanos}-{seq}")
}

fn normalize_account_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let stripped = trimmed.strip_prefix("zalo-").unwrap_or(trimmed).trim();
    if stripped.is_empty() {
        None
    } else {
        Some(stripped.to_string())
    }
}

async fn require_internal_secret(
    State(state): State<InternalState>,
    request: Request,
    next: Next,
) -> Response {
    let Some(expected) = state
        .config
        .internal_secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return unauthorized();
    };
    let provided = request
        .headers()
        .get(INTERNAL_SECRET_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or("");
    if !constant_time_eq(expected.as_bytes(), provided.as_bytes()) {
        return unauthorized();
    }
    next.run(request).await
}

async fn list_accounts(State(state): State<InternalState>) -> Response {
    let accounts = match state.service.store().list().await {
        Ok(items) => items,
        Err(err) => {
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, &err);
        }
    };
    let out: Vec<Value> = accounts
        .into_iter()
        .map(|account| {
            let running = state.service.running(&account.id);
            json!({
                "id": account.id,
                "channel": channel_name(&account.id),
                "kind": account.channel.as_str(),
                "label": account.label,
                "enabled": account.enabled,
                "running": running,
            })
        })
        .collect();
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "accounts": out,
        })),
    )
        .into_response()
}

#[derive(Debug, Clone, Deserialize)]
struct InternalSendBody {
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    channel: Option<String>,
    thread_id: String,
    #[serde(default)]
    is_group: Option<bool>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    file_paths: Option<Vec<String>>,
    #[serde(default)]
    attachments: Option<Vec<OutboundAttachment>>,
    #[serde(default)]
    proactive: Option<bool>,
    #[serde(default)]
    tag_all: Option<bool>,
    #[serde(default)]
    reply_to: Option<String>,
    #[serde(default)]
    delivery_id: Option<String>,
}

async fn resolve_target_channel(
    service: &ZaloService,
    channel: Option<&str>,
    account_id: Option<&str>,
) -> Result<(String, String), Response> {
    if let Some(raw_ch) = channel.map(str::trim).filter(|s| !s.is_empty()) {
        let Some(acc_id) = normalize_account_id(raw_ch) else {
            return Err(error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid channel",
            ));
        };
        let target_channel = if raw_ch.starts_with("zalo-") {
            raw_ch.to_string()
        } else {
            channel_name(&acc_id)
        };
        return Ok((target_channel, acc_id));
    }

    if let Some(raw_acc) = account_id.map(str::trim).filter(|s| !s.is_empty()) {
        let Some(acc_id) = normalize_account_id(raw_acc) else {
            return Err(error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid account_id",
            ));
        };
        return Ok((channel_name(&acc_id), acc_id));
    }

    let accounts = service.store().list().await.map_err(|err| {
        error_response(StatusCode::INTERNAL_SERVER_ERROR, &err)
    })?;
    for account in accounts {
        if service.running(&account.id) {
            return Ok((channel_name(&account.id), account.id));
        }
    }

    Err(error_response(
        StatusCode::SERVICE_UNAVAILABLE,
        "no running account available",
    ))
}

fn validate_attachment(item: &OutboundAttachment) -> bool {
    let filename_len = item.filename.chars().count();
    if let Some(fp) = item
        .file_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return fp.chars().count() <= 1024 && filename_len <= 255;
    }
    let has_base64 = item
        .data_base64
        .as_deref()
        .is_some_and(|b64| !b64.trim().is_empty());
    has_base64 && (1..=255).contains(&filename_len)
}

async fn send_message(State(state): State<InternalState>, body: Bytes) -> Response {
    let mut log = SendLog {
        account: String::new(),
        target: String::new(),
        kind: "unknown",
        result: "interrupted",
        status: None,
    };
    let response = process_send(state, body, &mut log).await;
    log.finish(response.status());
    response
}

async fn process_send(state: InternalState, body: Bytes, log: &mut SendLog) -> Response {
    let parsed: InternalSendBody = match serde_json::from_slice(&body) {
        Ok(val) => val,
        Err(err) => {
            return error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                &format!("invalid send request: {err}"),
            );
        }
    };

    let thread_id = parsed.thread_id.trim();
    log.target = thread_id.chars().take(200).collect();
    if thread_id.is_empty() || thread_id.chars().count() > 200 {
        return error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "thread_id must be between 1 and 200 characters",
        );
    }

    let (target_channel, acc_id) = match resolve_target_channel(
        &state.service,
        parsed.channel.as_deref(),
        parsed.account_id.as_deref(),
    )
    .await
    {
        Ok(resolved) => resolved,
        Err(resp) => return resp,
    };

    log.account = acc_id.chars().take(200).collect();

    let is_group = parsed.is_group.unwrap_or(false);
    let proactive = parsed.proactive.unwrap_or(true);
    let tag_all = parsed.tag_all.unwrap_or(false);
    let text = parsed.text.unwrap_or_default();
    let reply_to = parsed
        .reply_to
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let delivery_id = parsed
        .delivery_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if let Some(ref did) = delivery_id {
        if did.chars().count() > 200 {
            return error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "delivery_id must be at most 200 characters",
            );
        }
    }

    let mut metadata = HashMap::new();
    metadata.insert(
        "thread_type".to_string(),
        if is_group {
            THREAD_GROUP.to_string()
        } else {
            THREAD_USER.to_string()
        },
    );
    if is_group {
        metadata.insert("is_group".to_string(), "1".to_string());
    }
    metadata.insert(
        PROACTIVE.to_string(),
        if proactive { "1" } else { "0" }.to_string(),
    );
    if tag_all {
        metadata.insert("tag_all".to_string(), "1".to_string());
    }

    let mut attachments = parsed.attachments.unwrap_or_default();
    for raw_path in parsed.file_paths.unwrap_or_default() {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            continue;
        }
        attachments.push(OutboundAttachment {
            filename: String::new(),
            data_base64: None,
            file_path: Some(trimmed.to_string()),
            mime_type: None,
        });
    }

    if !attachments.is_empty() {
        log.kind = "attachments";
        if attachments.len() > MAX_ATTACHMENTS {
            return error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "at most 5 attachments are allowed per request",
            );
        }
        if !attachments.iter().all(validate_attachment) {
            return error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid attachment payload",
            );
        }
        let body = SendAttachmentBody {
            delivery_id: delivery_id.unwrap_or_else(generate_delivery_id),
            channel: target_channel,
            conversation_id: thread_id.to_string(),
            text,
            attachments,
            metadata,
        };
        let response = state.sender.send_attachment(body).await;
        log.result = "sent";
        return response;
    }

    log.kind = "text";
    if text.trim().is_empty() {
        return error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "text or attachments is required",
        );
    }

    if let Some(did) = delivery_id {
        let body = SendBody {
            delivery_id: did,
            channel: target_channel,
            conversation_id: thread_id.to_string(),
            user_id: None,
            reply_to,
            text,
            metadata,
        };
        let response = state.sender.send(body).await;
        // The parts go out in the background.
        log.result = "queued";
        return response;
    }

    let Some(channel) = state.service.channel_for_account(&acc_id) else {
        let (exists, _) = state.service.channel_state(&target_channel);
        let (status, message) = if exists {
            (StatusCode::SERVICE_UNAVAILABLE, "the channel is not running")
        } else {
            (StatusCode::UNPROCESSABLE_ENTITY, "no such account")
        };
        return error_response(status, message);
    };
    if !channel.listening() {
        return error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "the channel is not running",
        );
    }

    let Some(prepared) = channel.prepare(&text) else {
        return error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "the channel refused the reply",
        );
    };
    let parts = split_reply(&prepared, channel.capabilities().max_text_chars);
    let total = parts.len();
    for (idx, part_text) in parts.into_iter().enumerate() {
        let message = OutboundMessage {
            conversation_id: thread_id.to_string(),
            text: part_text,
            user_id: None,
            reply_to: if idx == 0 { reply_to.clone() } else { None },
            part: idx + 1,
            parts: total,
            metadata: metadata.clone(),
        };
        if let Err(err) = channel.send(&message).await {
            let status = if err.retryable {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::UNPROCESSABLE_ENTITY
            };
            return (
                status,
                Json(json!({
                    "ok": false,
                    "error": err.message,
                    "retryable": err.retryable,
                    "retry_after_s": err.retry_after_s,
                })),
            )
                .into_response();
        }
    }

    log.result = "sent";
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "channel": target_channel,
            "account_id": acc_id,
            "sent": total,
        })),
    )
        .into_response()
}

#[derive(Debug, Default, Deserialize)]
struct UploadMediaQuery {
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    mime_type: Option<String>,
}

async fn upload_media(
    State(state): State<InternalState>,
    query: Result<Query<UploadMediaQuery>, QueryRejection>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Query(query) = match query {
        Ok(q) => q,
        Err(err) => {
            return error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                &format!("invalid query parameters: {err}"),
            );
        }
    };

    if body.is_empty() {
        return error_response(StatusCode::BAD_REQUEST, "empty upload body");
    }
    if (body.len() as u64) > MAX_SHARED_MEDIA_BYTES {
        return error_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            "upload exceeds 50MB limit",
        );
    }

    let filename_hint = query
        .filename
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            headers
                .get(FILENAME_HEADER)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(DEFAULT_UPLOAD_FILENAME)
        .to_string();

    let mime_type = query
        .mime_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            headers
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .and_then(|raw| raw.split(';').next())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });

    let shared_dir = state.config.shared_media_dir.clone();
    let written = match tokio::task::spawn_blocking(move || {
        write_shared_media_bytes(
            &shared_dir,
            SHARED_UPLOADS_DIR,
            &filename_hint,
            &body,
            mime_type.as_deref(),
        )
    })
    .await
    {
        Ok(Ok(file)) => file,
        Ok(Err(err)) => {
            let status = if err.contains("exceeds maximum") {
                StatusCode::PAYLOAD_TOO_LARGE
            } else if err.contains("empty") {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            return error_response(status, &err);
        }
        Err(err) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("media upload task failed: {err}"),
            );
        }
    };

    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "file_path": written.rel_path,
            "filename": written.filename,
            "size_bytes": written.size_bytes,
            "mime_type": written.mime_type,
        })),
    )
        .into_response()
}

#[derive(Debug, Default, Deserialize)]
struct InternalEventsQuery {
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

async fn list_events(
    State(state): State<InternalState>,
    query: Result<Query<InternalEventsQuery>, QueryRejection>,
) -> Response {
    let Query(query) = match query {
        Ok(q) => q,
        Err(err) => {
            return error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                &format!("invalid query parameters: {err}"),
            );
        }
    };

    let account_id = query
        .account_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let kind = query
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let limit = query
        .limit
        .unwrap_or(DEFAULT_EVENTS_LIMIT)
        .clamp(1, MAX_EVENTS_LIMIT);

    let payload = state
        .service
        .local_recent_events(account_id, kind, limit)
        .await;
    (StatusCode::OK, Json(payload)).into_response()
}

pub fn internal_routes(config: Config, service: ZaloService, sender: Sender) -> Router {
    let state = InternalState {
        config,
        service,
        sender,
    };
    Router::new()
        .route("/accounts", get(list_accounts))
        .route("/send", post(send_message))
        .route("/media/upload", post(upload_media))
        .route("/events", get(list_events))
        .with_state(state.clone())
        .layer(middleware::from_fn_with_state(
            state,
            require_internal_secret,
        ))
}
