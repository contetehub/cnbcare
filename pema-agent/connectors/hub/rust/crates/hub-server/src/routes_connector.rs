use axum::body::Bytes;
use axum::extract::{OriginalUri, Query, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use hub_proto::{
    prepare_outbound, split_reply, ConnectorKind, ConnectorSendAttachmentReq, ConnectorSendReq,
    ConnectorSendResp, ConnectorTypingReq, HubError, PushPhotoReq,
};
use hub_store::{NewDelivery, NewPart, StoredAccount};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::auth::verify_connector_sig;
use crate::error::ConnectorApiError;
use crate::state::{max_text_chars_for, short_account_id, AppState};

const MAX_REMOTE_PHOTO_BYTES: usize = 15 * 1024 * 1024;
const DEFAULT_THREAD_LIMIT: i64 = 20;
const MAX_THREAD_LIMIT: i64 = 100;
const DEFAULT_MESSAGE_LIMIT: i64 = 30;
const MAX_MESSAGE_LIMIT: i64 = 200;

#[derive(Clone)]
struct ConnectorRouteState {
    app: AppState,
    connector: ConnectorKind,
}

pub fn connector_router(app: AppState, connector: ConnectorKind) -> Router {
    let state = ConnectorRouteState { app, connector };
    Router::new()
        .route("/health", get(handle_health))
        .route("/send", post(handle_send))
        .route("/send-attachment", post(handle_send_attachment))
        .route("/typing", post(handle_typing))
        .route("/accounts", get(handle_accounts).post(handle_accounts))
        .route("/threads", get(handle_threads_get).post(handle_threads_post))
        .route("/messages", get(handle_messages_get).post(handle_messages_post))
        .route("/reply-comment", post(handle_reply_comment))
        .route("/push-photo", post(handle_push_photo))
        .with_state(state)
}

fn check_sig(
    state: &ConnectorRouteState,
    method: &Method,
    uri: &OriginalUri,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<(), ConnectorApiError> {
    let key = state.app.config.connector_key(state.connector);
    if !verify_connector_sig(key, state.connector, method, uri, headers, body) {
        return Err(ConnectorApiError(HubError::new(
            StatusCode::UNAUTHORIZED.as_u16(),
            "UNAUTHORIZED",
            "Chữ ký connector không hợp lệ.",
        )));
    }
    Ok(())
}

fn parse_json_body<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, ConnectorApiError> {
    serde_json::from_slice(body)
        .map_err(|err| ConnectorApiError(HubError::invalid(format!("JSON không hợp lệ: {err}"))))
}

async fn resolve_send_account(
    state: &ConnectorRouteState,
    channel: &str,
    meta_account_id: Option<&str>,
) -> Result<StoredAccount, ConnectorApiError> {
    if let Some(acc) = state.app.resolve_account(state.connector, channel).await? {
        return Ok(acc);
    }
    if let Some(account_id) = meta_account_id {
        if let Some(acc) = state.app.resolve_account(state.connector, account_id).await? {
            return Ok(acc);
        }
    }
    Err(ConnectorApiError(HubError::not_found(
        "Không tìm thấy tài khoản cho kênh yêu cầu.",
    )))
}

async fn resolve_required_account(
    state: &ConnectorRouteState,
    account_id: &str,
) -> Result<StoredAccount, ConnectorApiError> {
    state
        .app
        .resolve_account(state.connector, account_id)
        .await?
        .ok_or_else(|| {
            ConnectorApiError(HubError::not_found(
                "Không tìm thấy tài khoản trên connector.",
            ))
        })
}

async fn handle_health(
    State(state): State<ConnectorRouteState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
) -> Result<Json<Value>, ConnectorApiError> {
    check_sig(&state, &method, &uri, &headers, &[])?;
    Ok(Json(json!({ "ok": true })))
}

async fn handle_send(
    State(state): State<ConnectorRouteState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<ConnectorSendResp>, ConnectorApiError> {
    check_sig(&state, &method, &uri, &headers, &body)?;
    let req: ConnectorSendReq = parse_json_body(&body)?;
    req.validate()?;

    let cleaned = prepare_outbound(&req.text)?;
    let chunks = split_reply(&cleaned, max_text_chars_for(state.connector));
    if chunks.is_empty() {
        return Err(ConnectorApiError(HubError::refused(
            "Câu trả lời không có nội dung để gửi.",
        )));
    }

    let meta_account_id = req.metadata.get("account_id").map(String::as_str);
    let acc = resolve_send_account(&state, &req.channel, meta_account_id).await?;
    if !acc.enabled {
        return Err(ConnectorApiError(HubError::refused(
            "Tài khoản đang tắt, không thể gửi tin.",
        )));
    }

    let parts = chunks
        .into_iter()
        .map(|chunk| NewPart {
            text: Some(chunk),
            media_ref: None,
        })
        .collect();

    let delivery = NewDelivery {
        connector: state.connector,
        channel: acc.channel_name.clone(),
        account_key: acc.account_key.clone(),
        conversation_id: req.conversation_id,
        delivery_id: req.delivery_id,
        user_id: req.user_id,
        reply_to: req.reply_to,
        metadata: req.metadata,
        parts,
    };
    let accepted = state.app.store.accept_delivery(&delivery).await?;
    state.app.outbox_notify.notify_one();
    Ok(Json(ConnectorSendResp {
        sent: accepted.parts,
    }))
}

async fn handle_send_attachment(
    State(state): State<ConnectorRouteState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<ConnectorSendResp>, ConnectorApiError> {
    check_sig(&state, &method, &uri, &headers, &body)?;
    let req: ConnectorSendAttachmentReq = parse_json_body(&body)?;
    req.validate()?;

    let caption = if req.text.trim().is_empty() {
        None
    } else {
        Some(prepare_outbound(&req.text)?)
    };

    let meta_account_id = req.metadata.get("account_id").map(String::as_str);
    let acc = resolve_send_account(&state, &req.channel, meta_account_id).await?;
    if !acc.enabled {
        return Err(ConnectorApiError(HubError::refused(
            "Tài khoản đang tắt, không thể gửi tệp đính kèm.",
        )));
    }

    let mut parts = Vec::with_capacity(req.attachments.len());
    for (idx, att) in req.attachments.iter().enumerate() {
        let raw_bytes = att.bytes()?;
        let mime = att
            .mime_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("application/octet-stream");
        let media_id = state
            .app
            .store
            .put_media(&acc.account_key, mime, &raw_bytes)
            .await?;
        parts.push(NewPart {
            text: if idx == 0 { caption.clone() } else { None },
            media_ref: Some(media_id.to_string()),
        });
    }

    let delivery = NewDelivery {
        connector: state.connector,
        channel: acc.channel_name.clone(),
        account_key: acc.account_key.clone(),
        conversation_id: req.conversation_id,
        delivery_id: req.delivery_id,
        user_id: None,
        reply_to: None,
        metadata: req.metadata,
        parts,
    };
    let accepted = state.app.store.accept_delivery(&delivery).await?;
    state.app.outbox_notify.notify_one();
    Ok(Json(ConnectorSendResp {
        sent: accepted.parts,
    }))
}

async fn handle_typing(
    State(state): State<ConnectorRouteState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ConnectorApiError> {
    check_sig(&state, &method, &uri, &headers, &body)?;
    let req: ConnectorTypingReq = parse_json_body(&body)?;
    if state.connector == ConnectorKind::Pancake {
        if let Ok(Some(acc)) = state
            .app
            .resolve_account(state.connector, &req.channel)
            .await
        {
            if acc.enabled {
                let _ = state.app.pancake.send_typing(&acc, &req.conversation_id).await;
            }
        }
    }
    Ok(Json(json!({})))
}

async fn handle_accounts(
    State(state): State<ConnectorRouteState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ConnectorApiError> {
    check_sig(&state, &method, &uri, &headers, &body)?;
    let accounts = state.app.store.list_accounts(Some(state.connector)).await?;
    let rows: Vec<Value> = accounts
        .iter()
        .map(|acc| {
            let view = acc.view();
            json!({
                "account_id": short_account_id(acc),
                "account_key": acc.account_key,
                "page_id": acc.id,
                "channel": acc.channel_name,
                "name": view.name,
                "enabled": acc.enabled,
                "expired": view.expired,
                "sandbox": acc.is_sandbox(),
            })
        })
        .collect();
    Ok(Json(json!({ "accounts": rows })))
}

#[derive(Debug, Default, Deserialize)]
struct ThreadsParams {
    #[serde(default, alias = "account_key", alias = "k")]
    account_id: String,
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    sync: Option<bool>,
}

async fn handle_threads_get(
    State(state): State<ConnectorRouteState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    Query(params): Query<ThreadsParams>,
) -> Result<Json<Value>, ConnectorApiError> {
    check_sig(&state, &method, &uri, &headers, &[])?;
    execute_list_threads(&state, params).await
}

async fn handle_threads_post(
    State(state): State<ConnectorRouteState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ConnectorApiError> {
    check_sig(&state, &method, &uri, &headers, &body)?;
    let params: ThreadsParams = parse_json_body(&body)?;
    execute_list_threads(&state, params).await
}

async fn execute_list_threads(
    state: &ConnectorRouteState,
    params: ThreadsParams,
) -> Result<Json<Value>, ConnectorApiError> {
    let acc = resolve_required_account(state, &params.account_id).await?;
    let limit = params
        .limit
        .unwrap_or(DEFAULT_THREAD_LIMIT)
        .clamp(1, MAX_THREAD_LIMIT);
    let sync = params.sync.unwrap_or(false);

    let mut threads = match state.connector {
        ConnectorKind::Pancake => state.app.pancake.list_threads(&acc, limit, sync).await?,
        ConnectorKind::Tiktok => state.app.tiktok.list_threads(&acc, limit, sync).await?,
    };

    if let Some(needle) = params
        .query
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
    {
        let q = needle.to_lowercase();
        threads.retain(|t| {
            t.name.to_lowercase().contains(&q)
                || t.id.to_lowercase().contains(&q)
                || t.peer
                    .as_deref()
                    .is_some_and(|p| p.to_lowercase().contains(&q))
                || t.snippet
                    .as_deref()
                    .is_some_and(|s| s.to_lowercase().contains(&q))
        });
    }

    Ok(Json(json!({ "threads": threads })))
}

#[derive(Debug, Default, Deserialize)]
struct MessagesParams {
    #[serde(default, alias = "account_key", alias = "k")]
    account_id: String,
    #[serde(default, alias = "id")]
    thread_id: String,
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    sync: Option<bool>,
}

async fn handle_messages_get(
    State(state): State<ConnectorRouteState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    Query(params): Query<MessagesParams>,
) -> Result<Json<Value>, ConnectorApiError> {
    check_sig(&state, &method, &uri, &headers, &[])?;
    execute_get_messages(&state, params).await
}

async fn handle_messages_post(
    State(state): State<ConnectorRouteState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ConnectorApiError> {
    check_sig(&state, &method, &uri, &headers, &body)?;
    let params: MessagesParams = parse_json_body(&body)?;
    execute_get_messages(&state, params).await
}

async fn execute_get_messages(
    state: &ConnectorRouteState,
    params: MessagesParams,
) -> Result<Json<Value>, ConnectorApiError> {
    let acc = resolve_required_account(state, &params.account_id).await?;
    let tid = params.thread_id.trim();
    if tid.is_empty() {
        return Err(ConnectorApiError(HubError::invalid("Thiếu thread_id.")));
    }
    let limit = params
        .limit
        .unwrap_or(DEFAULT_MESSAGE_LIMIT)
        .clamp(1, MAX_MESSAGE_LIMIT);
    let sync = params.sync.unwrap_or(false);

    let conv = match state.connector {
        ConnectorKind::Pancake => state.app.pancake.get_conversation(&acc, tid, limit, sync).await?,
        ConnectorKind::Tiktok => state.app.tiktok.get_conversation(&acc, tid, limit, sync).await?,
    };
    let val = serde_json::to_value(conv).map_err(|_| HubError::internal())?;
    Ok(Json(val))
}

#[derive(Debug, Deserialize)]
struct ConnectorReplyCommentBody {
    #[serde(default)]
    delivery_id: Option<String>,
    #[serde(default)]
    request_id: Option<String>,
    #[serde(alias = "account_key", alias = "k")]
    account_id: String,
    #[serde(default)]
    thread_id: Option<String>,
    comment_id: String,
    text: String,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    private_reply: Option<bool>,
}

async fn handle_reply_comment(
    State(state): State<ConnectorRouteState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ConnectorApiError> {
    check_sig(&state, &method, &uri, &headers, &body)?;
    let req: ConnectorReplyCommentBody = parse_json_body(&body)?;
    let acc = resolve_required_account(&state, &req.account_id).await?;
    if !acc.enabled {
        return Err(ConnectorApiError(HubError::refused("Tài khoản đang tắt.")));
    }
    if req.comment_id.trim().is_empty() {
        return Err(ConnectorApiError(HubError::invalid("Thiếu comment_id.")));
    }

    let cleaned = prepare_outbound(&req.text)?;
    let private_reply =
        req.mode.as_deref() == Some("private") || req.private_reply.unwrap_or(false);
    let req_id = req
        .delivery_id
        .or(req.request_id)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("reply-{}", Uuid::new_v4()));
    let thread_id = req
        .thread_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| req.comment_id.clone());

    let platform_message_id = match state.connector {
        ConnectorKind::Pancake => {
            let reply_req = hub_pancake::ReplyCommentReq {
                account_key: acc.account_key.clone(),
                thread_id,
                comment_id: req.comment_id,
                text: cleaned,
                private_reply,
                request_id: Some(req_id),
            };
            let out = state.app.pancake.reply_comment(&acc, &reply_req).await?;
            out.platform_message_id
        }
        ConnectorKind::Tiktok => {
            let reply_req = hub_tiktok::TikTokCommentReplyReq {
                account_key: acc.account_key.clone(),
                thread_id,
                comment_id: req.comment_id,
                text: cleaned,
                request_id: Some(req_id),
            };
            let out = state
                .app
                .tiktok
                .comment_to_message(&acc, &reply_req)
                .await?;
            out.platform_message_id
        }
    };

    Ok(Json(json!({
        "ok": true,
        "sent": true,
        "message_id": platform_message_id,
    })))
}

#[derive(Debug, Deserialize)]
struct ConnectorPushPhotoBody {
    #[serde(default, alias = "requestId")]
    delivery_id: Option<String>,
    #[serde(default, alias = "request_id")]
    request_id: Option<String>,
    #[serde(alias = "account_key", alias = "accountKey", alias = "k")]
    account_id: String,
    #[serde(alias = "threadId")]
    thread_id: String,
    #[serde(default, alias = "photoUrl")]
    photo_url: Option<String>,
    #[serde(default)]
    mime: Option<String>,
    #[serde(default, alias = "dataBase64", alias = "image_base64", alias = "imageBase64")]
    data_base64: Option<String>,
    #[serde(default)]
    caption: Option<String>,
    #[serde(default, alias = "fileName")]
    file_name: Option<String>,
    #[serde(default)]
    purpose: Option<String>,
}

async fn handle_push_photo(
    State(state): State<ConnectorRouteState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ConnectorApiError> {
    check_sig(&state, &method, &uri, &headers, &body)?;
    let req: ConnectorPushPhotoBody = parse_json_body(&body)?;
    let acc = resolve_required_account(&state, &req.account_id).await?;
    if !acc.enabled {
        return Err(ConnectorApiError(HubError::refused("Tài khoản đang tắt.")));
    }
    if req.thread_id.trim().is_empty() {
        return Err(ConnectorApiError(HubError::invalid("Thiếu thread_id.")));
    }

    let caption = match req.caption.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(text) => Some(prepare_outbound(text)?),
        None => None,
    };

    let (mime, data_base64) = match req.data_base64.filter(|s| !s.trim().is_empty()) {
        Some(b64) => (
            req.mime
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("image/jpeg")
                .to_string(),
            b64,
        ),
        None => {
            let url = req
                .photo_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ConnectorApiError(HubError::invalid("Thiếu photo_url hoặc data_base64."))
                })?;
            download_https_photo(&state.app.external_http, url).await?
        }
    };

    let push_req = PushPhotoReq {
        account_key: acc.account_key.clone(),
        thread_id: req.thread_id,
        request_id: req.delivery_id.or(req.request_id),
        media_id: None,
        patient_id: None,
        file_name: req.file_name,
        mime,
        data_base64,
        caption,
        purpose: req.purpose,
    };

    let resp = match state.connector {
        ConnectorKind::Pancake => state.app.pancake.push_photo(&acc, &push_req).await?,
        ConnectorKind::Tiktok => state.app.tiktok.push_photo(&acc, &push_req).await?,
    };
    let val = serde_json::to_value(resp).map_err(|_| HubError::internal())?;
    Ok(Json(val))
}

async fn download_https_photo(
    client: &reqwest::Client,
    raw_url: &str,
) -> Result<(String, String), ConnectorApiError> {
    let parsed = reqwest::Url::parse(raw_url)
        .map_err(|_| ConnectorApiError(HubError::invalid("photo_url không hợp lệ.")))?;
    if parsed.scheme() != "https"
        || parsed.host_str().is_none_or(str::is_empty)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(ConnectorApiError(HubError::invalid(
            "photo_url phải là liên kết https hợp lệ.",
        )));
    }

    let mut resp = client.get(parsed).send().await.map_err(|_| {
        ConnectorApiError(HubError::unavailable(
            "Không tải được ảnh từ liên kết photo_url.",
        ))
    })?;
    if !resp.status().is_success() {
        return Err(ConnectorApiError(HubError::unavailable(format!(
            "Tải ảnh từ photo_url trả lỗi HTTP {}.",
            resp.status().as_u16()
        ))));
    }

    let mime = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("image/jpeg")
        .to_string();

    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|_| {
        ConnectorApiError(HubError::unavailable("Lỗi đọc dữ liệu ảnh từ photo_url."))
    })? {
        if buf.len() + chunk.len() > MAX_REMOTE_PHOTO_BYTES {
            return Err(ConnectorApiError(HubError::new(
                413,
                "TOO_LARGE",
                "Ảnh tải về vượt quá giới hạn kích thước.",
            )));
        }
        buf.extend_from_slice(&chunk);
    }
    if buf.is_empty() {
        return Err(ConnectorApiError(HubError::invalid(
            "Tệp ảnh tải về rỗng.",
        )));
    }

    Ok((mime, BASE64_STANDARD.encode(&buf)))
}
