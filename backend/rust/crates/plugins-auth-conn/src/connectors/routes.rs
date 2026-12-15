//! HTTP routes for the `connectors` plugin:
//! - Admin routes (`/v1/plugins/connectors`):
//!   `GET /`, `POST /`, `DELETE /:name`, `POST /:name/enable`, `POST /:name/disable`, `POST /:name/remove`
//! - Hook routes (`/v1/hooks/connectors`):
//!   `PUT /channels/:name`, `DELETE /channels/:name`,
//!   `POST /channels/:name/inbound`, `POST /channels/:name/observed`, `POST /channels/:name/typing`

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use agent_proto::{valid_channel_name, InboundMessage, ObservedMessage, Origin};
use axum::extract::{OriginalUri, Path, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use bytes::Bytes;
use chrono::{DateTime, NaiveDateTime, Utc};
use regex::Regex;
use serde::Deserialize;
use serde_json::json;
use sqlx::Row;
use tracing::error;

use crate::connectors::channel::{ChannelInboundError, ChannelSettings};
use crate::connectors::plugin::{
    is_valid_connector_name, owns_channel, ConnectorError, ConnectorsState,
};
use crate::connectors::signing::{connector_of, verify};

pub const PROTOCOL: i64 = 1;
pub const MAX_BODY_BYTES: usize = 1_000_000;
const MAX_ID_CHARS: usize = 300;
const MAX_METADATA_KEYS: usize = 50;

fn callback_url_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^https?://[^\s/]+").expect("valid callback_url regex"))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateBody {
    name: String,
}

#[derive(Debug, Deserialize)]
struct ChannelBody {
    protocol: i64,
    callback_url: String,
    #[serde(default)]
    max_text_chars: Option<usize>,
    #[serde(default)]
    markdown: bool,
    #[serde(default)]
    rules: String,
    #[serde(default)]
    disabled_tools: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct InboundBody {
    conversation_id: String,
    user_id: String,
    message_id: String,
    text: String,
    #[serde(default)]
    metadata: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct ObservedBody {
    conversation_id: String,
    message_id: String,
    text: String,
    origin: Origin,
    #[serde(default)]
    sender_id: String,
    #[serde(default)]
    is_group: bool,
    #[serde(default)]
    sender_name: String,
    #[serde(default)]
    user_id: String,
    #[serde(default)]
    answered: bool,
    #[serde(default)]
    at: String,
    #[serde(default)]
    metadata: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct TypingBody {
    conversation_id: String,
}

fn json_error(status: StatusCode, detail: impl Into<String>) -> Response {
    (status, Json(json!({ "detail": detail.into() }))).into_response()
}

fn connector_error_response(err: ConnectorError) -> Response {
    let status = StatusCode::from_u16(err.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    json_error(status, err.message)
}

fn valid_id(value: &str) -> bool {
    let len = value.chars().count();
    (1..=MAX_ID_CHARS).contains(&len)
}

fn parse_moment(text: &str) -> DateTime<Utc> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Utc::now();
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return dt.with_timezone(&Utc);
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return naive.and_utc();
        }
    }
    Utc::now()
}

pub fn connector_admin_routes(state: Arc<ConnectorsState>) -> Router {
    Router::new()
        .route("/", get(list_connectors).post(create_connector))
        .route("/:name", delete(revoke_connector))
        .route("/:name/enable", post(enable_connector))
        .route("/:name/disable", post(disable_connector))
        .route("/:name/remove", post(remove_connector))
        .with_state(state)
}

pub fn connector_hook_routes(state: Arc<ConnectorsState>) -> Router {
    Router::new()
        .route("/channels/:name", put(put_channel).delete(delete_channel))
        .route("/channels/:name/inbound", post(handle_inbound))
        .route("/channels/:name/observed", post(handle_observed))
        .route("/channels/:name/typing", post(handle_typing))
        .with_state(state)
}

// ============================================================================
// Admin Handlers
// ============================================================================

async fn list_connectors(State(state): State<Arc<ConnectorsState>>) -> Response {
    match state.connectors().await {
        Ok(list) => (StatusCode::OK, Json(json!({ "connectors": list }))).into_response(),
        Err(err) => connector_error_response(err),
    }
}

async fn create_connector(State(state): State<Arc<ConnectorsState>>, body: Bytes) -> Response {
    let req: CreateBody = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return json_error(StatusCode::UNPROCESSABLE_ENTITY, "Dữ liệu không hợp lệ"),
    };
    if !is_valid_connector_name(&req.name) {
        return json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Tên connector chỉ dùng a-z, 0-9, '_' hoặc '-', tối đa 32 ký tự.",
        );
    }
    match state.create(&req.name).await {
        Ok(key) => (
            StatusCode::CREATED,
            Json(json!({ "name": req.name, "key": key })),
        )
            .into_response(),
        Err(err) => connector_error_response(err),
    }
}

async fn revoke_connector(
    State(state): State<Arc<ConnectorsState>>,
    Path(name): Path<String>,
) -> Response {
    match state.revoke(&name).await {
        Ok(true) => (StatusCode::OK, Json(json!({ "revoked": name }))).into_response(),
        Ok(false) => json_error(StatusCode::NOT_FOUND, "Không có connector này."),
        Err(err) => connector_error_response(err),
    }
}

async fn enable_connector(
    State(state): State<Arc<ConnectorsState>>,
    Path(name): Path<String>,
) -> Response {
    match state.set_enabled(&name, true).await {
        Ok(true) => (StatusCode::OK, Json(json!({ "name": name }))).into_response(),
        Ok(false) => json_error(StatusCode::NOT_FOUND, "Không có connector này."),
        Err(err) => connector_error_response(err),
    }
}

async fn disable_connector(
    State(state): State<Arc<ConnectorsState>>,
    Path(name): Path<String>,
) -> Response {
    match state.set_enabled(&name, false).await {
        Ok(true) => (StatusCode::OK, Json(json!({ "name": name }))).into_response(),
        Ok(false) => json_error(StatusCode::NOT_FOUND, "Không có connector này."),
        Err(err) => connector_error_response(err),
    }
}

async fn remove_connector(
    State(state): State<Arc<ConnectorsState>>,
    Path(name): Path<String>,
) -> Response {
    match state.remove(&name).await {
        Ok(true) => (StatusCode::OK, Json(json!({ "name": name }))).into_response(),
        Ok(false) => json_error(StatusCode::NOT_FOUND, "Không có connector này."),
        Err(err) => connector_error_response(err),
    }
}

// ============================================================================
// Hook Handlers (HMAC-SHA256 verified against OriginalUri path)
// ============================================================================

async fn verify_signed(
    state: &ConnectorsState,
    method: &Method,
    headers: &HeaderMap,
    original_uri: Option<OriginalUri>,
    uri: &Uri,
    body: &Bytes,
) -> Result<String, Response> {
    // IMPORTANT: nested axum routers strip `/v1/hooks/connectors` from `uri.path()`.
    // Use `OriginalUri` when present so HMAC matches the exact path signed by the connector.
    let path = original_uri
        .map(|o| o.0.path().to_string())
        .unwrap_or_else(|| uri.path().to_string());

    let Some(name) = connector_of(headers) else {
        return Err(json_error(StatusCode::UNAUTHORIZED, "unauthorized"));
    };
    let key = if is_valid_connector_name(&name) {
        state.key(&name).await
    } else {
        None
    };
    let Some(key) = key else {
        return Err(json_error(StatusCode::UNAUTHORIZED, "unauthorized"));
    };
    if !verify(&key, headers, method.as_str(), &path, body) {
        return Err(json_error(StatusCode::UNAUTHORIZED, "unauthorized"));
    }
    if body.len() > MAX_BODY_BYTES {
        return Err(json_error(StatusCode::PAYLOAD_TOO_LARGE, "body too large"));
    }
    Ok(name)
}

fn check_owns(connector: &str, channel: &str) -> Result<(), Response> {
    if !valid_channel_name(channel) || !owns_channel(connector, channel) {
        return Err(json_error(
            StatusCode::FORBIDDEN,
            "channel not allowed for this connector",
        ));
    }
    Ok(())
}

fn parse_hook_body<T: for<'de> Deserialize<'de>>(body: &Bytes) -> Result<T, Response> {
    serde_json::from_slice(body).map_err(|_| json_error(StatusCode::BAD_REQUEST, "invalid body"))
}

async fn put_channel(
    State(state): State<Arc<ConnectorsState>>,
    Path(name): Path<String>,
    method: Method,
    headers: HeaderMap,
    original_uri: Option<OriginalUri>,
    uri: Uri,
    body: Bytes,
) -> Response {
    let connector = match verify_signed(&state, &method, &headers, original_uri, &uri, &body).await
    {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    if let Err(resp) = check_owns(&connector, &name) {
        return resp;
    }

    let req: ChannelBody = match parse_hook_body(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if req.protocol != PROTOCOL {
        return json_error(StatusCode::BAD_REQUEST, format!("protocol {PROTOCOL} only"));
    }

    let url_len = req.callback_url.chars().count();
    if !(8..=500).contains(&url_len) || !callback_url_regex().is_match(&req.callback_url) {
        return json_error(StatusCode::BAD_REQUEST, "invalid body");
    }
    if let Some(limit) = req.max_text_chars {
        if !(1..=100_000).contains(&limit) {
            return json_error(StatusCode::BAD_REQUEST, "invalid body");
        }
    }
    if req.rules.chars().count() > 4000
        || req.disabled_tools.len() > 100
        || req.disabled_tools.iter().any(|t| t.chars().count() > 64)
    {
        return json_error(StatusCode::BAD_REQUEST, "invalid body");
    }

    let settings = ChannelSettings {
        connector: connector.clone(),
        callback_url: req.callback_url,
        max_text_chars: req.max_text_chars,
        markdown: req.markdown,
        rules: req.rules,
        disabled_tools: req.disabled_tools,
    };

    if let Err(err) = state.put_channel(&connector, &name, settings).await {
        return connector_error_response(err);
    }
    (StatusCode::OK, Json(json!({}))).into_response()
}

async fn delete_channel(
    State(state): State<Arc<ConnectorsState>>,
    Path(name): Path<String>,
    method: Method,
    headers: HeaderMap,
    original_uri: Option<OriginalUri>,
    uri: Uri,
    body: Bytes,
) -> Response {
    let connector = match verify_signed(&state, &method, &headers, original_uri, &uri, &body).await
    {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    if let Err(resp) = check_owns(&connector, &name) {
        return resp;
    }
    if let Err(err) = state.delete_channel(&connector, &name).await {
        return connector_error_response(err);
    }
    (StatusCode::OK, Json(json!({}))).into_response()
}

async fn handle_inbound(
    State(state): State<Arc<ConnectorsState>>,
    Path(name): Path<String>,
    method: Method,
    headers: HeaderMap,
    original_uri: Option<OriginalUri>,
    uri: Uri,
    body: Bytes,
) -> Response {
    let connector = match verify_signed(&state, &method, &headers, original_uri, &uri, &body).await
    {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    if let Err(resp) = check_owns(&connector, &name) {
        return resp;
    }

    let req: InboundBody = match parse_hook_body(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if !valid_id(&req.conversation_id)
        || !valid_id(&req.user_id)
        || !valid_id(&req.message_id)
        || req.metadata.len() > MAX_METADATA_KEYS
    {
        return json_error(StatusCode::BAD_REQUEST, "invalid body");
    }

    let Some(channel) = state.channel_of(&connector, &name) else {
        return json_error(StatusCode::NOT_FOUND, "channel not registered");
    };
    state.touch(&name).await;

    if req.text.trim().is_empty() {
        return (StatusCode::OK, Json(json!({ "ingress_id": null }))).into_response();
    }

    let external_id = req.message_id.replace('\0', "");
    let inbound = InboundMessage {
        channel: name.clone(),
        conversation_id: req.conversation_id,
        user_id: req.user_id,
        message_id: req.message_id,
        text: req.text,
        metadata: req.metadata,
        trusted: None,
    };

    if let Err(err) = channel.handle_inbound(inbound).await {
        return match err {
            ChannelInboundError::NotStarted(_) => {
                let mut resp = json_error(StatusCode::SERVICE_UNAVAILABLE, "channel is starting");
                resp.headers_mut()
                    .insert("Retry-After", HeaderValue::from_static("3"));
                resp
            }
            ChannelInboundError::Receive(inner) => {
                error!(channel = %name, error = %inner, "failed to enqueue inbound message");
                json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "failed to accept inbound message",
                )
            }
        };
    }

    let ctx = state.ctx();
    let ingress_id: Option<i64> = match sqlx::query(
        "SELECT id FROM agent_rt.agent_ingress \
         WHERE tenant_id = $1 AND agent = $2 AND channel = $3 AND external_id = $4 \
         LIMIT 1",
    )
    .bind(&ctx.tenant_id)
    .bind(&ctx.agent_name)
    .bind(&name)
    .bind(&external_id)
    .fetch_optional(&ctx.db)
    .await
    {
        Ok(Some(row)) => row.try_get::<i64, _>("id").ok(),
        Ok(None) => None,
        Err(err) => {
            error!(channel = %name, error = %err, "failed to query ingress_id");
            None
        }
    };

    (StatusCode::OK, Json(json!({ "ingress_id": ingress_id }))).into_response()
}

async fn handle_observed(
    State(state): State<Arc<ConnectorsState>>,
    Path(name): Path<String>,
    method: Method,
    headers: HeaderMap,
    original_uri: Option<OriginalUri>,
    uri: Uri,
    body: Bytes,
) -> Response {
    let connector = match verify_signed(&state, &method, &headers, original_uri, &uri, &body).await
    {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    if let Err(resp) = check_owns(&connector, &name) {
        return resp;
    }

    let req: ObservedBody = match parse_hook_body(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if !valid_id(&req.conversation_id)
        || !valid_id(&req.message_id)
        || req.sender_id.chars().count() > MAX_ID_CHARS
        || req.sender_name.chars().count() > MAX_ID_CHARS
        || req.user_id.chars().count() > MAX_ID_CHARS
        || req.metadata.len() > MAX_METADATA_KEYS
    {
        return json_error(StatusCode::BAD_REQUEST, "invalid body");
    }

    if state.channel_of(&connector, &name).is_none() {
        return json_error(StatusCode::NOT_FOUND, "channel not registered");
    }
    state.touch(&name).await;

    state
        .observe(ObservedMessage {
            channel: name,
            conversation_id: req.conversation_id,
            sender_id: req.sender_id,
            message_id: req.message_id,
            text: req.text,
            origin: req.origin,
            is_group: req.is_group,
            sender_name: req.sender_name,
            user_id: req.user_id,
            answered: req.answered,
            at: parse_moment(&req.at),
            metadata: req.metadata,
        })
        .await;

    (StatusCode::OK, Json(json!({}))).into_response()
}

async fn handle_typing(
    State(state): State<Arc<ConnectorsState>>,
    Path(name): Path<String>,
    method: Method,
    headers: HeaderMap,
    original_uri: Option<OriginalUri>,
    uri: Uri,
    body: Bytes,
) -> Response {
    let connector = match verify_signed(&state, &method, &headers, original_uri, &uri, &body).await
    {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    if let Err(resp) = check_owns(&connector, &name) {
        return resp;
    }

    let req: TypingBody = match parse_hook_body(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if !valid_id(&req.conversation_id) {
        return json_error(StatusCode::BAD_REQUEST, "invalid body");
    }

    let Some(channel) = state.channel_of(&connector, &name) else {
        return json_error(StatusCode::NOT_FOUND, "channel not registered");
    };
    state.touch(&name).await;
    channel.handle_typing(req.conversation_id);

    (StatusCode::OK, Json(json!({}))).into_response()
}
