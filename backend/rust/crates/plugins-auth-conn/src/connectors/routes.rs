//! HTTP routes for the `connectors` plugin:
//! - Admin routes (`/v1/plugins/connectors`):
//!   `GET /`, `POST /`, `DELETE /:name`, `POST /:name/enable`, `POST /:name/disable`, `POST /:name/remove`,
//!   `GET /ops-owners`, `PUT /ops-owners` (owner list for `ops-*` channels, L4),
//!   `GET /assignments/:channel`, `PUT /assignments/:channel` (role of a channel, L4)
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

use crate::connectors::assignments::{ChannelMode, NotReady};
use crate::connectors::channel::{ChannelInboundError, ChannelSettings};
use crate::connectors::owners::{
    is_owner, is_owner_dm, normalize_owners, ops_channel_name, validate_owners, OpsOwner,
};
use crate::connectors::plugin::{
    is_valid_connector_name, owns_channel, ConnectorError, ConnectorsState,
};
use crate::connectors::signing::{connector_of, verify};
use crate::send_guard::{parse_draft_command, DraftCommand};
use crate::web::routes::{run_draft_approval, DraftRun};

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
#[serde(deny_unknown_fields)]
struct OpsOwnersBody {
    owners: Vec<OpsOwner>,
}

/// Both fields are required; `role` may be `null` (`deserialize_with` turns off serde's
/// "missing means `None`").
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AssignmentBody {
    #[serde(deserialize_with = "Option::deserialize")]
    role: Option<String>,
    proactive: bool,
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
    #[serde(default)]
    require_role: bool,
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
    let mut resp = json_error(status, err.message);
    if status == StatusCode::SERVICE_UNAVAILABLE {
        resp.headers_mut()
            .insert("Retry-After", HeaderValue::from_static("3"));
    }
    resp
}

fn starting_response() -> Response {
    connector_error_response(ConnectorError::new(503, "channel is starting"))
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
        // Static segment: axum (matchit) matches it before the `/:name` parameter route.
        .route("/ops-owners", get(get_ops_owners).put(put_ops_owners))
        .route(
            "/assignments/:channel",
            get(get_assignment).put(put_assignment),
        )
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

/// `GET /ops-owners`: the owner list and the base channels an owner may be set on.
async fn get_ops_owners(State(state): State<Arc<ConnectorsState>>) -> Response {
    match state.ops_channel_options().await {
        Ok(channels) => (
            StatusCode::OK,
            Json(json!({ "owners": state.ops_owners(), "channels": channels })),
        )
            .into_response(),
        Err(err) => connector_error_response(err),
    }
}

/// `PUT /ops-owners`: replaces the whole owner list (`{ "owners": [...] }`); 422 `{detail}`
/// on a bad list. Dashboard only: no model tool and no connector can reach this route.
async fn put_ops_owners(State(state): State<Arc<ConnectorsState>>, body: Bytes) -> Response {
    let req: OpsOwnersBody = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return json_error(StatusCode::UNPROCESSABLE_ENTITY, "Dữ liệu không hợp lệ"),
    };
    let owners = normalize_owners(req.owners);
    if let Err(detail) = validate_owners(&owners) {
        return json_error(StatusCode::UNPROCESSABLE_ENTITY, detail);
    }
    match state.set_ops_owners(owners).await {
        Ok(saved) => (StatusCode::OK, Json(json!({ "owners": saved }))).into_response(),
        Err(err) => connector_error_response(err),
    }
}

/// `GET /assignments/:channel`: the role of one channel and the roles it can take.
async fn get_assignment(
    State(state): State<Arc<ConnectorsState>>,
    Path(channel): Path<String>,
) -> Response {
    match state.assignment_view(&channel).await {
        Ok(view) => (StatusCode::OK, Json(view)).into_response(),
        Err(err) => connector_error_response(err),
    }
}

/// `PUT /assignments/:channel`. Dashboard only: no model tool and no connector can reach it.
async fn put_assignment(
    State(state): State<Arc<ConnectorsState>>,
    Path(channel): Path<String>,
    body: Bytes,
) -> Response {
    let req: AssignmentBody = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return json_error(StatusCode::UNPROCESSABLE_ENTITY, "Dữ liệu không hợp lệ"),
    };
    match state
        .set_assignment(&channel, req.role, req.proactive)
        .await
    {
        Ok(view) => (StatusCode::OK, Json(view)).into_response(),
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
        require_role: req.require_role,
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
    let mut inbound = InboundMessage {
        channel: name.clone(),
        conversation_id: req.conversation_id,
        user_id: req.user_id,
        message_id: req.message_id,
        text: req.text,
        metadata: req.metadata,
        trusted: None,
    };

    // Owner channel (L4, L7 (e)): a private message from a listed owner of this channel. The
    // user id comes from the signed body of the connector owning this channel; group and
    // observe messages never qualify.
    let owner_dm = is_owner_dm(&state.ops_owners(), &name, &inbound);
    let ops_name = ops_channel_name(&name);
    // The channel's role decides who is answered at all; anything else stops here, unstored.
    let accepted = match state.channel_mode(&name) {
        Ok(ChannelMode::Customers) => true,
        Ok(ChannelMode::OwnersOnly) => owner_dm,
        Ok(ChannelMode::Silent) => false,
        Err(NotReady) => return starting_response(),
    };
    if !accepted {
        return (StatusCode::OK, Json(json!({ "ingress_id": null }))).into_response();
    }
    if owner_dm {
        // Draft commands are handled by code here, before the hub: no model turn runs.
        if let Some(command) = parse_draft_command(&inbound.text) {
            let reply = owner_command_reply(&state, &ops_name, command).await;
            let mut metadata = BTreeMap::new();
            metadata.insert(agent_proto::THREAD_TYPE.to_string(), "user".to_string());
            let delivery_id = format!("ops-cmd:{name}:{}", inbound.message_id);
            if let Err(err) = channel
                .send_proactive_message(&delivery_id, &inbound.conversation_id, &reply, metadata)
                .await
            {
                error!(channel = %name, error = %err, "the reply to an owner command was not delivered");
            }
            return (StatusCode::OK, Json(json!({ "ingress_id": null }))).into_response();
        }
    }

    // The channel the message is handed to; the ingress lookup below uses the same name.
    let target_name = if owner_dm { ops_name.clone() } else { name.clone() };
    let handed = if owner_dm {
        match state.owner_channel(&ops_name) {
            Some(owner_ch) => {
                inbound.channel = ops_name.clone();
                owner_ch.handle_inbound(inbound).await
            }
            // Owner listed but the owner channel is not registered yet: never fall back to
            // another channel; let the connector retry.
            None => Err(ChannelInboundError::NotStarted(ops_name.clone())),
        }
    } else {
        channel.handle_inbound(inbound).await
    };

    if let Err(err) = handed {
        return match err {
            ChannelInboundError::NotStarted(_) => starting_response(),
            ChannelInboundError::Receive(inner) => {
                error!(channel = %target_name, error = %inner, "failed to enqueue inbound message");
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
    .bind(&target_name)
    .bind(&external_id)
    .fetch_optional(&ctx.db)
    .await
    {
        Ok(Some(row)) => row.try_get::<i64, _>("id").ok(),
        Ok(None) => None,
        Err(err) => {
            error!(channel = %target_name, error = %err, "failed to query ingress_id");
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

    match state.channel_mode(&name) {
        Ok(ChannelMode::Customers) => {}
        Ok(ChannelMode::OwnersOnly | ChannelMode::Silent) => {
            return (StatusCode::OK, Json(json!({}))).into_response()
        }
        Err(NotReady) => return starting_response(),
    }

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
    // A typing signal is not worth a retry: not ready counts as silent.
    let mode = state.channel_mode(&name).unwrap_or(ChannelMode::Silent);
    if mode == ChannelMode::Silent {
        return (StatusCode::OK, Json(json!({}))).into_response();
    }
    // A private chat is keyed by the peer's user id: an owner typing to this channel belongs
    // to the owner channel's conversation.
    if is_owner(&state.ops_owners(), &name, &req.conversation_id) {
        if let Some(owner_ch) = state.owner_channel(&ops_channel_name(&name)) {
            owner_ch.handle_typing(req.conversation_id);
            return (StatusCode::OK, Json(json!({}))).into_response();
        }
    }
    if mode == ChannelMode::Customers {
        channel.handle_typing(req.conversation_id);
    }

    (StatusCode::OK, Json(json!({}))).into_response()
}

// ============================================================================
// Owner draft commands (`duyệt <mã>` / `hủy <mã>` in an `ops-*` private chat)
// ============================================================================

const OWNER_CMD_NOT_READY: &str = "Chưa xử lý được: phanh gửi tin chưa sẵn sàng.";

/// `detail` without a trailing period, so the reply does not end in "..".
fn clean_detail(detail: &str) -> &str {
    detail.trim().trim_end_matches('.')
}

/// Runs one owner command and writes the reply text (code-written; never starts with a command
/// word). Only drafts created by this very owner channel (`source_name == ops-<base>`) are
/// touched; any other draft answers exactly like a missing one.
async fn owner_command_reply(state: &ConnectorsState, ops_name: &str, command: DraftCommand) -> String {
    let Some(qc) = state.quick_connect() else {
        return OWNER_CMD_NOT_READY.to_string();
    };
    let guard = qc.send_guard();
    let id = match &command {
        DraftCommand::Approve(id) | DraftCommand::Reject(id) => id.clone(),
    };
    let not_found = format!("Không có nháp {id} trong cuộc chat này.");

    match guard.get_draft(&id).await {
        Ok(Some(draft)) if draft.source_name.as_deref() == Some(ops_name) => {}
        Ok(_) => return not_found,
        Err(err) => {
            return format!("Chưa xử lý được nháp {id}: {}.", clean_detail(&err.message));
        }
    }

    match command {
        DraftCommand::Reject(_) => match guard.reject_draft(&id).await {
            Ok(_) => format!("Đã hủy nháp {id}."),
            Err(err) if err.status == 404 => not_found,
            Err(err) if err.status == 409 => {
                format!("Nháp {id} không còn chờ duyệt: {}.", clean_detail(&err.message))
            }
            Err(err) => format!("Chưa hủy được nháp {id}: {}.", clean_detail(&err.message)),
        },
        DraftCommand::Approve(_) => match run_draft_approval(&qc, &id).await {
            DraftRun::Sent { draft, .. } => {
                let to = draft
                    .recipient_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .unwrap_or(draft.recipient_id.as_str());
                format!("Đã gửi nháp {id} tới {to}.")
            }
            DraftRun::SendFailed { detail, .. } => format!(
                "Đã duyệt nháp {id} nhưng gửi lỗi: {}. Không tự gửi lại.",
                clean_detail(&detail)
            ),
            DraftRun::Refused { status: 404, .. } => not_found,
            DraftRun::Refused { status: 409, detail } => {
                format!("Nháp {id} không còn chờ duyệt: {}.", clean_detail(&detail))
            }
            DraftRun::Refused { status: 429, detail } => format!(
                "Chưa gửi nháp {id}: {}. Nháp vẫn chờ; duyệt lại sau hoặc nâng trần trên bảng điều khiển.",
                clean_detail(&detail)
            ),
            DraftRun::Refused { detail, .. } => {
                format!("Chưa gửi nháp {id}: {}. Nháp vẫn chờ.", clean_detail(&detail))
            }
        },
    }
}
