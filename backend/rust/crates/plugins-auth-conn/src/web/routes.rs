//! HTTP routes for the `web` plugin:
//! - Public hook routes (`/v1/hooks/web`): `GET /state`, `POST /setup`, `POST /login`,
//!   `POST /connect/pair/claim`, `GET /connect/info`, `GET /connect/zalo/groups`,
//!   `GET /connect/zalo/messages`, `POST /connect/zalo/send`,
//!   `GET /connect/zalo/capabilities`, `POST /connect/zalo/call`
//! - Admin routes (`/v1/plugins/web`): `GET /me`, `POST /password`,
//!   `GET /api-keys`, `POST /api-keys`, `DELETE /api-keys/:key_id`,
//!   `GET /quick-connect/state`, `GET /quick-connect/groups`, `POST /quick-connect/tickets`,
//!   `DELETE /quick-connect/tickets/:ticket_id`, `POST /quick-connect/channels/:channel_id/revoke`,
//!   `POST /quick-connect/channels/:channel_id/kinds`,
//!   `DELETE /quick-connect/channels/:channel_id`, `POST /quick-connect/pause`

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration as StdDuration, Instant};

use agent_proto::Principal;
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use bytes::Bytes;
use chrono::{DateTime, Duration, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tracing::{error, info, warn};

use crate::connectors::tools::{
    fetch_zalo_groups, filter_groups_for_quick_connect, read_zalo_group_messages,
    send_zalo_group_message, AttachmentArg, ZaloSendError, ZaloSendRequest,
};
use crate::connectors::zalo_actions_core::{
    execute_zalo_action_core, fetch_zalo_catalog, filter_zalo_catalog, find_catalog_action,
    is_forbidden_zca_action,
};
use crate::quick_connect::{
    check_action_kind, check_call_group_scope, is_valid_qc_id, text_triggers_tag_all,
    zalo_call_audit_detail, zalo_sent_audit_detail, ChannelMode, CreateTicketInput,
    QuickConnectError, QuickConnectPolicy, QuickConnectStore, ZaloActionKind,
};
use crate::web::tokens;
use crate::web::users::{normal_email, ApiKey, Directory, User};

pub const PASSWORD_MIN: usize = 10;
pub const PASSWORD_MAX: usize = 200;
pub const LOGIN_FAILURES: usize = 5;
pub const LOGIN_WINDOW_S: f64 = 300.0;

fn email_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[^@\s]+@[^@\s]+$").expect("valid email regex"))
}

fn key_id_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[0-9a-f]{1,32}$").expect("valid key_id regex"))
}

/// Sliding-window rate limiter per client key.
struct WindowLimiter {
    limit: usize,
    window: StdDuration,
    events: Mutex<HashMap<String, VecDeque<Instant>>>,
}

impl WindowLimiter {
    fn new(limit: usize, window_s: f64) -> Self {
        Self {
            limit,
            window: StdDuration::from_secs_f64(window_s),
            events: Mutex::new(HashMap::new()),
        }
    }

    fn blocked(&self, key: &str, now: Instant) -> bool {
        let mut map = self.events.lock().unwrap_or_else(|e| e.into_inner());
        let Some(queue) = map.get_mut(key) else {
            return false;
        };
        while let Some(&front) = queue.front() {
            if now.saturating_duration_since(front) >= self.window {
                queue.pop_front();
            } else {
                break;
            }
        }
        if queue.is_empty() {
            map.remove(key);
            return false;
        }
        queue.len() >= self.limit
    }

    fn count(&self, key: &str, now: Instant) {
        let mut map = self.events.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(key.to_string()).or_default().push_back(now);
    }
}

#[derive(Clone)]
struct WebRouteState {
    directory: Arc<Directory>,
    quick_connect: Arc<QuickConnectStore>,
    lifetime: Duration,
    failures: Arc<WindowLimiter>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    email: String,
    password: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordChange {
    current_password: String,
    new_password: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NewApiKey {
    name: String,
}

#[derive(Debug, Serialize)]
struct SessionResponse {
    token: String,
    expires_at: DateTime<Utc>,
    email: String,
}

#[derive(Debug, Serialize)]
struct StateResponse {
    needs_setup: bool,
}

#[derive(Debug, Serialize)]
struct MeResponse {
    email: String,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
struct CreatedApiKeyResponse {
    id: String,
    name: String,
    created_at: DateTime<Utc>,
    key: String,
}

fn json_error(status: StatusCode, detail: impl Into<String>) -> Response {
    (status, Json(json!({ "detail": detail.into() }))).into_response()
}

fn parse_json<T: for<'de> Deserialize<'de>>(body: &Bytes) -> Result<T, Response> {
    serde_json::from_slice(body)
        .map_err(|_| json_error(StatusCode::UNPROCESSABLE_ENTITY, "Dữ liệu không hợp lệ"))
}

fn validate_email(email: &str) -> Result<(), Response> {
    let len = email.chars().count();
    if !(3..=254).contains(&len) || !email_regex().is_match(email) {
        return Err(json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Email không hợp lệ",
        ));
    }
    Ok(())
}

fn validate_password(password: &str, min_len: usize) -> Result<(), Response> {
    let len = password.chars().count();
    if len < min_len || len > PASSWORD_MAX {
        return Err(json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("Mật khẩu phải từ {min_len} đến {PASSWORD_MAX} ký tự"),
        ));
    }
    Ok(())
}

async fn issue_session(
    state: &WebRouteState,
    user: &User,
) -> Result<SessionResponse, Response> {
    let key = state.directory.signing_key().await.map_err(|err| {
        error!(error = %err, "failed to load web signing key");
        json_error(StatusCode::INTERNAL_SERVER_ERROR, "Không thể tạo phiên đăng nhập")
    })?;
    let (token, expires_at) =
        tokens::issue(&key, &user.email, user.token_version, Utc::now(), state.lifetime).map_err(
            |err| {
                error!(error = %err, "failed to issue JWT");
                json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Không thể tạo phiên đăng nhập",
                )
            },
        )?;
    Ok(SessionResponse {
        token,
        expires_at,
        email: user.email.clone(),
    })
}

fn extract_client_ip(headers: &HeaderMap, connect_info: Option<ConnectInfo<SocketAddr>>) -> String {
    if let Some(ConnectInfo(addr)) = connect_info {
        return addr.ip().to_string();
    }
    if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        if let Some(first) = xff.split(',').next().map(str::trim).filter(|s| !s.is_empty()) {
            return first.to_string();
        }
    }
    if let Some(real_ip) = headers.get("x-real-ip").and_then(|v| v.to_str().ok()) {
        let trimmed = real_ip.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "unknown".to_string()
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let auth = headers.get("authorization")?.to_str().ok()?;
    let (scheme, rest) = auth.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = rest.trim();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

/// Resolves the dashboard `User` from `Extension<Principal>` (if injected by gateway)
/// OR directly from `Authorization: Bearer <jwt>` via `Directory`.
async fn resolve_account(
    directory: &Directory,
    headers: &HeaderMap,
    ext_principal: Option<Extension<Principal>>,
) -> Result<User, Response> {
    let user = if let Some(Extension(principal)) = ext_principal {
        directory.user(&principal.subject).await.map_err(|err| {
            error!(error = %err, "failed to load dashboard user");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "Không thể tải tài khoản")
        })?
    } else if let Some(token) = extract_bearer_token(headers) {
        directory.authenticate_jwt(token).await.map_err(|err| {
            error!(error = %err, "failed to verify dashboard JWT");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "Không thể xác thực phiên")
        })?
    } else {
        None
    };

    user.ok_or_else(|| json_error(StatusCode::NOT_FOUND, "Không phải tài khoản dashboard"))
}

pub fn public_routes(
    directory: Arc<Directory>,
    quick_connect: Arc<QuickConnectStore>,
    lifetime: Duration,
) -> Router {
    let state = WebRouteState {
        directory,
        quick_connect,
        lifetime,
        failures: Arc::new(WindowLimiter::new(LOGIN_FAILURES, LOGIN_WINDOW_S)),
    };
    Router::new()
        .route("/state", get(handle_state))
        .route("/setup", post(handle_setup))
        .route("/login", post(handle_login))
        .route("/connect/pair/claim", post(handle_connect_pair_claim))
        .route("/connect/info", get(handle_connect_info))
        .route("/connect/zalo/groups", get(handle_connect_zalo_groups))
        .route("/connect/zalo/messages", get(handle_connect_zalo_messages))
        .route("/connect/zalo/send", post(handle_connect_zalo_send))
        .route(
            "/connect/zalo/capabilities",
            get(handle_connect_zalo_capabilities),
        )
        .route("/connect/zalo/call", post(handle_connect_zalo_call))
        .with_state(state)
}

pub fn admin_routes(
    directory: Arc<Directory>,
    quick_connect: Arc<QuickConnectStore>,
    lifetime: Duration,
) -> Router {
    let state = WebRouteState {
        directory,
        quick_connect,
        lifetime,
        failures: Arc::new(WindowLimiter::new(LOGIN_FAILURES, LOGIN_WINDOW_S)),
    };
    Router::new()
        .route("/me", get(handle_me))
        .route("/password", post(handle_change_password))
        .route("/api-keys", get(handle_list_api_keys).post(handle_create_api_key))
        .route("/api-keys/:key_id", delete(handle_delete_api_key))
        .route("/quick-connect/state", get(handle_qc_state))
        .route("/quick-connect/groups", get(handle_qc_groups))
        .route("/quick-connect/tickets", post(handle_qc_create_ticket))
        .route(
            "/quick-connect/tickets/:ticket_id",
            delete(handle_qc_cancel_ticket),
        )
        .route(
            "/quick-connect/channels/:channel_id/revoke",
            post(handle_qc_revoke_channel),
        )
        .route(
            "/quick-connect/channels/:channel_id/kinds",
            post(handle_qc_set_channel_kinds),
        )
        .route(
            "/quick-connect/channels/:channel_id",
            delete(handle_qc_delete_channel),
        )
        .route("/quick-connect/pause", post(handle_qc_pause))
        .with_state(state)
}

async fn handle_state(State(state): State<WebRouteState>) -> Response {
    match state.directory.has_users().await {
        Ok(has) => (StatusCode::OK, Json(StateResponse { needs_setup: !has })).into_response(),
        Err(err) => {
            error!(error = %err, "failed to check dashboard setup state");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "Không thể kiểm tra trạng thái")
        }
    }
}

async fn handle_setup(State(state): State<WebRouteState>, body: Bytes) -> Response {
    let req: Credentials = match parse_json(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if let Err(resp) = validate_email(&req.email) {
        return resp;
    }
    if let Err(resp) = validate_password(&req.password, PASSWORD_MIN) {
        return resp;
    }

    let created = match state
        .directory
        .create_owner(&req.email, &req.password, Utc::now())
        .await
    {
        Ok(Some(user)) => user,
        Ok(None) => {
            return json_error(
                StatusCode::CONFLICT,
                "Đã có tài khoản quản trị - hãy đăng nhập",
            );
        }
        Err(err) => {
            error!(error = %err, "failed to create dashboard owner");
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, "Không thể tạo tài khoản");
        }
    };

    info!("the dashboard's first account was created");
    match issue_session(&state, &created).await {
        Ok(session) => (StatusCode::CREATED, Json(session)).into_response(),
        Err(resp) => resp,
    }
}

async fn handle_login(
    State(state): State<WebRouteState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    body: Bytes,
) -> Response {
    let req: Credentials = match parse_json(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if let Err(resp) = validate_email(&req.email) {
        return resp;
    }
    if let Err(resp) = validate_password(&req.password, 1) {
        return resp;
    }

    let keys = [
        format!("ip:{}", extract_client_ip(&headers, connect_info)),
        format!("user:{}", normal_email(&req.email)),
    ];
    let now = Instant::now();
    if keys.iter().any(|k| state.failures.blocked(k, now)) {
        return json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "Sai quá nhiều lần - thử lại sau ít phút",
        );
    }

    let user = match state.directory.check_login(&req.email, &req.password).await {
        Ok(Some(u)) => u,
        Ok(None) => {
            for k in &keys {
                state.failures.count(k, now);
            }
            return json_error(StatusCode::UNAUTHORIZED, "Email hoặc mật khẩu không đúng");
        }
        Err(err) => {
            error!(error = %err, "failed to verify dashboard login");
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, "Không thể đăng nhập lúc này");
        }
    };

    match issue_session(&state, &user).await {
        Ok(session) => (StatusCode::OK, Json(session)).into_response(),
        Err(resp) => resp,
    }
}

async fn handle_me(
    State(state): State<WebRouteState>,
    headers: HeaderMap,
    ext_principal: Option<Extension<Principal>>,
) -> Response {
    let user = match resolve_account(&state.directory, &headers, ext_principal).await {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    (
        StatusCode::OK,
        Json(MeResponse {
            email: user.email,
            created_at: user.created_at,
        }),
    )
        .into_response()
}

async fn handle_change_password(
    State(state): State<WebRouteState>,
    headers: HeaderMap,
    ext_principal: Option<Extension<Principal>>,
    body: Bytes,
) -> Response {
    let req: PasswordChange = match parse_json(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if let Err(resp) = validate_password(&req.current_password, 1) {
        return resp;
    }
    if let Err(resp) = validate_password(&req.new_password, PASSWORD_MIN) {
        return resp;
    }

    let user = match resolve_account(&state.directory, &headers, ext_principal).await {
        Ok(u) => u,
        Err(resp) => return resp,
    };

    match state
        .directory
        .check_login(&user.email, &req.current_password)
        .await
    {
        Ok(Some(_)) => {}
        Ok(None) => {
            return json_error(StatusCode::FORBIDDEN, "Mật khẩu hiện tại không đúng");
        }
        Err(err) => {
            error!(error = %err, "failed to check current password");
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, "Không thể kiểm tra mật khẩu");
        }
    }

    let updated = match state.directory.set_password(&user, &req.new_password).await {
        Ok(u) => u,
        Err(err) => {
            error!(error = %err, "failed to update dashboard password");
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, "Không thể đổi mật khẩu");
        }
    };

    info!("the password of a dashboard account was changed; older logins ended");
    match issue_session(&state, &updated).await {
        Ok(session) => (StatusCode::OK, Json(session)).into_response(),
        Err(resp) => resp,
    }
}

async fn handle_list_api_keys(State(state): State<WebRouteState>) -> Response {
    match state.directory.api_keys().await {
        Ok(keys) => (StatusCode::OK, Json::<Vec<ApiKey>>(keys)).into_response(),
        Err(err) => {
            error!(error = %err, "failed to list API keys");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "Không thể tải danh sách API key")
        }
    }
}

async fn handle_create_api_key(State(state): State<WebRouteState>, body: Bytes) -> Response {
    let req: NewApiKey = match parse_json(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let name_len = req.name.chars().count();
    if !(1..=100).contains(&name_len) {
        return json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Tên API key phải từ 1 đến 100 ký tự",
        );
    }

    match state.directory.create_api_key(&req.name, Utc::now()).await {
        Ok((meta, text)) => {
            info!(key_id = %meta.id, "API key made");
            (
                StatusCode::CREATED,
                Json(CreatedApiKeyResponse {
                    id: meta.id,
                    name: meta.name,
                    created_at: meta.created_at,
                    key: text,
                }),
            )
                .into_response()
        }
        Err(err) => {
            error!(error = %err, "failed to create API key");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "Không thể tạo API key")
        }
    }
}

async fn handle_delete_api_key(
    State(state): State<WebRouteState>,
    Path(key_id): Path<String>,
) -> Response {
    if !key_id_regex().is_match(&key_id) {
        return json_error(StatusCode::UNPROCESSABLE_ENTITY, "Mã API key không hợp lệ");
    }
    match state.directory.delete_api_key(&key_id).await {
        Ok(true) => {
            info!(key_id = %key_id, "API key revoked");
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(false) => json_error(StatusCode::NOT_FOUND, "Không có API key này"),
        Err(err) => {
            error!(error = %err, key_id = %key_id, "failed to delete API key");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "Không thể xóa API key")
        }
    }
}

// ============================================================================
// Quick Connect Admin Handlers (`/v1/plugins/web/quick-connect/...`)
// ============================================================================

fn qc_error_response(err: QuickConnectError) -> Response {
    let status = StatusCode::from_u16(err.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    json_error(status, err.message)
}

fn unauthorized_bearer(detail: &str) -> Response {
    let mut resp = json_error(StatusCode::UNAUTHORIZED, detail);
    resp.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Bearer"),
    );
    resp
}

#[derive(Debug, Default, Deserialize)]
struct QcStateQuery {
    #[serde(default)]
    refresh_groups: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct QcGroupsQuery {
    #[serde(default = "default_true")]
    refresh: bool,
}

#[derive(Debug, Deserialize)]
struct CreateTicketBody {
    name: String,
    mode: ChannelMode,
    #[serde(default)]
    all_report_groups: bool,
    #[serde(default)]
    allowed_group_ids: Vec<String>,
    #[serde(default)]
    allow_tag_all: bool,
    #[serde(default)]
    ticket_ttl_seconds: Option<i64>,
    #[serde(default)]
    channel_ttl_hours: Option<u32>,
    #[serde(default)]
    rate_per_minute: Option<u32>,
    #[serde(default)]
    daily_quota: Option<u32>,
    #[serde(default)]
    base_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PauseBody {
    paused: bool,
}

async fn handle_qc_state(
    State(state): State<WebRouteState>,
    Query(query): Query<QcStateQuery>,
) -> Response {
    let snapshot = match state.quick_connect.state_snapshot().await {
        Ok(s) => s,
        Err(err) => return qc_error_response(err),
    };

    let (zalo_online, zalo_error, groups) = match state.quick_connect.connectors_state() {
        Some(conn) => match fetch_zalo_groups(&conn, query.refresh_groups, None).await {
            Ok(fetched) => (fetched.online, None, fetched.groups),
            Err(err) => {
                warn!(error = %err, "quick-connect state failed to query Zalo groups");
                (false, Some(err), Vec::new())
            }
        },
        None => (false, None, Vec::new()),
    };

    (
        StatusCode::OK,
        Json(json!({
            "global_paused": snapshot.global_paused,
            "paused": snapshot.global_paused,
            "zalo_online": zalo_online,
            "zalo_error": zalo_error,
            "groups": groups,
            "tickets": snapshot.tickets,
            "channels": snapshot.channels,
            "events": snapshot.events,
        })),
    )
        .into_response()
}

async fn handle_qc_groups(
    State(state): State<WebRouteState>,
    Query(query): Query<QcGroupsQuery>,
) -> Response {
    let Some(conn) = state.quick_connect.connectors_state() else {
        return (
            StatusCode::OK,
            Json(json!({
                "online": false,
                "zalo_online": false,
                "zalo_error": null,
                "groups": [],
            })),
        )
            .into_response();
    };

    match fetch_zalo_groups(&conn, query.refresh, None).await {
        Ok(fetched) => (
            StatusCode::OK,
            Json(json!({
                "online": fetched.online,
                "zalo_online": fetched.online,
                "zalo_error": null,
                "groups": fetched.groups,
            })),
        )
            .into_response(),
        Err(err) => {
            warn!(error = %err, "quick-connect groups failed to query Zalo connector");
            (
                StatusCode::OK,
                Json(json!({
                    "online": false,
                    "zalo_online": false,
                    "zalo_error": err,
                    "groups": [],
                })),
            )
                .into_response()
        }
    }
}

async fn handle_qc_create_ticket(
    State(state): State<WebRouteState>,
    body: Bytes,
) -> Response {
    let req: CreateTicketBody = match parse_json(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };

    let input = CreateTicketInput {
        name: req.name,
        mode: req.mode,
        all_report_groups: req.all_report_groups,
        allowed_group_ids: req.allowed_group_ids,
        allow_tag_all: req.allow_tag_all,
        ticket_ttl_seconds: req.ticket_ttl_seconds,
        channel_ttl_hours: req.channel_ttl_hours,
        rate_per_minute: req.rate_per_minute,
        daily_quota: req.daily_quota,
        base_url: req.base_url,
    };

    match state.quick_connect.create_ticket(input).await {
        Ok(ticket) => {
            info!(ticket_id = %ticket.id, "quick-connect ticket created");
            let mut body_val = serde_json::to_value(&ticket).unwrap_or_else(|_| json!({}));
            if let Some(map) = body_val.as_object_mut() {
                if let Ok(nested) = serde_json::to_value(&ticket) {
                    map.insert("ticket".to_string(), nested);
                }
            }
            (StatusCode::CREATED, Json(body_val)).into_response()
        }
        Err(err) => qc_error_response(err),
    }
}

async fn handle_qc_cancel_ticket(
    State(state): State<WebRouteState>,
    Path(ticket_id): Path<String>,
) -> Response {
    if !is_valid_qc_id(&ticket_id) {
        return json_error(StatusCode::UNPROCESSABLE_ENTITY, "Mã vé không hợp lệ");
    }
    match state.quick_connect.cancel_ticket(&ticket_id).await {
        Ok(true) => (StatusCode::OK, Json(json!({ "cancelled": true }))).into_response(),
        Ok(false) => json_error(StatusCode::NOT_FOUND, "Không tìm thấy vé ghép nối này"),
        Err(err) => qc_error_response(err),
    }
}

async fn handle_qc_revoke_channel(
    State(state): State<WebRouteState>,
    Path(channel_id): Path<String>,
) -> Response {
    if !is_valid_qc_id(&channel_id) {
        return json_error(StatusCode::UNPROCESSABLE_ENTITY, "Mã kênh không hợp lệ");
    }
    match state.quick_connect.revoke_channel(&channel_id).await {
        Ok(true) => {
            info!(channel_id = %channel_id, "quick-connect channel revoked");
            (StatusCode::OK, Json(json!({ "revoked": true }))).into_response()
        }
        Ok(false) => json_error(StatusCode::NOT_FOUND, "Không tìm thấy kênh kết nối này"),
        Err(err) => qc_error_response(err),
    }
}

#[derive(Debug, Deserialize)]
struct ChannelKindsBody {
    allow_write: bool,
    allow_send: bool,
}

async fn handle_qc_set_channel_kinds(
    State(state): State<WebRouteState>,
    Path(channel_id): Path<String>,
    body: Bytes,
) -> Response {
    if !is_valid_qc_id(&channel_id) {
        return json_error(StatusCode::NOT_FOUND, "Không tìm thấy kênh kết nối này");
    }
    let req: ChannelKindsBody = match parse_json(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    match state
        .quick_connect
        .set_channel_kinds(&channel_id, req.allow_write, req.allow_send)
        .await
    {
        Ok(channel) => {
            info!(channel_id = %channel_id, allow_write = req.allow_write, allow_send = req.allow_send, "quick-connect channel kinds updated");
            (StatusCode::OK, Json(json!({ "channel": channel }))).into_response()
        }
        Err(err) => qc_error_response(err),
    }
}

async fn handle_qc_delete_channel(
    State(state): State<WebRouteState>,
    Path(channel_id): Path<String>,
) -> Response {
    if !is_valid_qc_id(&channel_id) {
        return json_error(StatusCode::UNPROCESSABLE_ENTITY, "Mã kênh không hợp lệ");
    }
    match state.quick_connect.delete_channel(&channel_id).await {
        Ok(true) => (StatusCode::OK, Json(json!({ "deleted": true }))).into_response(),
        Ok(false) => json_error(StatusCode::NOT_FOUND, "Không tìm thấy kênh kết nối này"),
        Err(err) => qc_error_response(err),
    }
}

async fn handle_qc_pause(State(state): State<WebRouteState>, body: Bytes) -> Response {
    let req: PauseBody = match parse_json(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    match state.quick_connect.set_global_paused(req.paused).await {
        Ok(global_paused) => {
            info!(global_paused, "quick-connect pause state updated");
            (
                StatusCode::OK,
                Json(json!({
                    "global_paused": global_paused,
                    "paused": global_paused,
                })),
            )
                .into_response()
        }
        Err(err) => qc_error_response(err),
    }
}

// ============================================================================
// Quick Connect External Hook Handlers (`/v1/hooks/web/connect/...`)
// ============================================================================

#[derive(Debug, Deserialize)]
struct PairClaimBody {
    code: String,
    #[serde(default)]
    client_info: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ConnectGroupsQuery {
    #[serde(default)]
    refresh: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct ConnectZaloMessagesQuery {
    thread_id: String,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    sender: Option<String>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    account_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ConnectZaloSendBody {
    thread_id: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    tag_all: bool,
    #[serde(default)]
    attachments: Option<Vec<AttachmentArg>>,
    #[serde(default)]
    idempotency_key: Option<String>,
}

async fn authenticate_connect_channel(
    state: &WebRouteState,
    headers: &HeaderMap,
    ip: &str,
) -> Result<(crate::quick_connect::QuickConnectPolicy, u32), Response> {
    let Some(token) = extract_bearer_token(headers) else {
        return Err(unauthorized_bearer("Yêu cầu Authorization: Bearer cnb_ch_..."));
    };
    match state
        .quick_connect
        .authenticate_channel(token, Some(ip))
        .await
    {
        Ok(Some(found)) => Ok(found),
        Ok(None) => Err(unauthorized_bearer(
            "Khóa kết nối không hợp lệ, đã bị thu hồi hoặc đã hết hạn",
        )),
        Err(err) => Err(qc_error_response(err)),
    }
}

async fn handle_connect_pair_claim(
    State(state): State<WebRouteState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    body: Bytes,
) -> Response {
    let req: PairClaimBody = match parse_json(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let ip = extract_client_ip(&headers, connect_info);
    match state
        .quick_connect
        .claim_ticket(&req.code, req.client_info.as_deref(), &ip)
        .await
    {
        Ok(claimed) => {
            info!(channel_id = %claimed.channel_id, "quick-connect channel paired");
            (StatusCode::OK, Json(claimed)).into_response()
        }
        Err(err) => qc_error_response(err),
    }
}

async fn handle_connect_info(
    State(state): State<WebRouteState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
) -> Response {
    let ip = extract_client_ip(&headers, connect_info);
    let (policy, daily_remaining) = match authenticate_connect_channel(&state, &headers, &ip).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let info_resp = QuickConnectStore::build_info_response(&policy, daily_remaining);
    (StatusCode::OK, Json(info_resp)).into_response()
}

async fn handle_connect_zalo_groups(
    State(state): State<WebRouteState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    Query(query): Query<ConnectGroupsQuery>,
) -> Response {
    let ip = extract_client_ip(&headers, connect_info);
    let (policy, _) = match authenticate_connect_channel(&state, &headers, &ip).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };

    if policy.global_paused {
        return json_error(
            StatusCode::FORBIDDEN,
            "Quick Connect đang tạm dừng toàn cục",
        );
    }
    if !policy.mode.allows_zalo() {
        return json_error(
            StatusCode::FORBIDDEN,
            "Kênh kết nối này chỉ cho phép chat, không có quyền truy cập nhóm Zalo",
        );
    }

    let Some(conn) = state.quick_connect.connectors_state() else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Connector Zalo chưa sẵn sàng",
        );
    };

    let mut fetched = match fetch_zalo_groups(&conn, query.refresh.unwrap_or(false), None).await {
        Ok(f) if f.online => f,
        Ok(_) => {
            return json_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Chưa có tài khoản Zalo nào đang hoạt động",
            );
        }
        Err(err) => {
            warn!(error = %err, "connect/zalo/groups failed to query Zalo connector");
            return json_error(
                StatusCode::BAD_GATEWAY,
                "Không thể lấy danh sách nhóm từ connector Zalo",
            );
        }
    };

    if query.refresh.is_none() && fetched.groups.is_empty() {
        if let Ok(refreshed) = fetch_zalo_groups(&conn, true, None).await {
            if refreshed.online {
                fetched = refreshed;
            }
        }
    }

    let filtered = filter_groups_for_quick_connect(&fetched.groups, &policy);
    (StatusCode::OK, Json(json!({ "groups": filtered }))).into_response()
}

async fn handle_connect_zalo_messages(
    State(state): State<WebRouteState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    Query(query): Query<ConnectZaloMessagesQuery>,
) -> Response {
    let ip = extract_client_ip(&headers, connect_info);
    let (policy, _) = match authenticate_connect_channel(&state, &headers, &ip).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };

    if policy.global_paused {
        state
            .quick_connect
            .record_event(
                "zalo_read_denied",
                Some(&policy.channel_id),
                None,
                Some(&policy.name),
                Some(&ip),
                Some("global_paused"),
            )
            .await;
        return json_error(
            StatusCode::FORBIDDEN,
            "Quick Connect đang tạm dừng toàn cục",
        );
    }

    if !policy.mode.allows_zalo() {
        state
            .quick_connect
            .record_event(
                "zalo_read_denied",
                Some(&policy.channel_id),
                None,
                Some(&policy.name),
                Some(&ip),
                Some("mode chat_only"),
            )
            .await;
        return json_error(
            StatusCode::FORBIDDEN,
            "Kênh kết nối này chỉ cho phép chat, không có quyền đọc tin nhắn nhóm Zalo",
        );
    }

    let Some(conn) = state.quick_connect.connectors_state() else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Connector Zalo chưa sẵn sàng",
        );
    };

    let limit = query.limit.unwrap_or(50);
    match read_zalo_group_messages(
        &conn,
        &query.thread_id,
        query.account_id.as_deref(),
        limit,
        query.sender.as_deref(),
        query.query.as_deref(),
        Some(&policy),
    )
    .await
    {
        Ok(payload) => {
            let tid = payload
                .get("thread_id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(query.thread_id.trim());
            let total = payload
                .get("total")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let detail = format!("thread_id={tid} total={total}");
            state
                .quick_connect
                .record_event(
                    "zalo_messages_read",
                    Some(&policy.channel_id),
                    None,
                    Some(&policy.name),
                    Some(&ip),
                    Some(&detail),
                )
                .await;
            (StatusCode::OK, Json(payload)).into_response()
        }
        Err(ZaloSendError::BadInput(msg)) => json_error(StatusCode::UNPROCESSABLE_ENTITY, msg),
        Err(ZaloSendError::Forbidden(msg)) => {
            state
                .quick_connect
                .record_event(
                    "zalo_read_denied",
                    Some(&policy.channel_id),
                    None,
                    Some(&policy.name),
                    Some(&ip),
                    Some(&msg),
                )
                .await;
            json_error(StatusCode::FORBIDDEN, msg)
        }
        Err(ZaloSendError::NotFound(msg)) => json_error(StatusCode::NOT_FOUND, msg),
        Err(ZaloSendError::Unavailable(msg)) => json_error(StatusCode::SERVICE_UNAVAILABLE, msg),
        Err(ZaloSendError::Upstream(msg)) => json_error(StatusCode::BAD_GATEWAY, msg),
    }
}

fn extract_idempotency_key(headers: &HeaderMap, body_key: Option<&str>) -> Option<String> {
    let raw = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| body_key.map(str::trim).filter(|s| !s.is_empty()))?;
    let len = raw.chars().count();
    if !(1..=128).contains(&len) || raw.chars().any(char::is_control) {
        return None;
    }
    Some(raw.to_string())
}

async fn handle_connect_zalo_send(
    State(state): State<WebRouteState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    body: Bytes,
) -> Response {
    let ip = extract_client_ip(&headers, connect_info);
    let (policy, _) = match authenticate_connect_channel(&state, &headers, &ip).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };

    let req: ConnectZaloSendBody = match parse_json(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };

    let Some(idem_key) = extract_idempotency_key(&headers, req.idempotency_key.as_deref()) else {
        return json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Thiếu hoặc sai Idempotency-Key (bắt buộc 1..=128 ký tự qua header Idempotency-Key hoặc field idempotency_key)",
        );
    };

    // Deduplicate 24h BEFORE checking quota or sending.
    match state
        .quick_connect
        .check_idempotency(&policy.channel_id, &idem_key)
        .await
    {
        Ok(Some(cached)) => return (StatusCode::OK, Json(cached)).into_response(),
        Ok(None) => {}
        Err(err) => return qc_error_response(err),
    }

    if policy.global_paused {
        state
            .quick_connect
            .record_event(
                "zalo_send_denied",
                Some(&policy.channel_id),
                None,
                Some(&policy.name),
                Some(&ip),
                Some("global_paused"),
            )
            .await;
        return json_error(
            StatusCode::FORBIDDEN,
            "Quick Connect đang tạm dừng toàn cục",
        );
    }

    if !policy.mode.allows_zalo() {
        state
            .quick_connect
            .record_event(
                "zalo_send_denied",
                Some(&policy.channel_id),
                None,
                Some(&policy.name),
                Some(&ip),
                Some("mode chat_only"),
            )
            .await;
        return json_error(
            StatusCode::FORBIDDEN,
            "Kênh kết nối này không có quyền gửi tin Zalo",
        );
    }

    let thread_id = req.thread_id.trim().to_string();
    let text = req.text.unwrap_or_default();
    let attachments = req.attachments.unwrap_or_default();
    if thread_id.is_empty() {
        return json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Thiếu mã thread_id của nhóm Zalo nhận tin",
        );
    }
    if text.trim().is_empty() && attachments.is_empty() {
        return json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Cần cung cấp nội dung tin nhắn (text) hoặc ít nhất một file đính kèm (attachments)",
        );
    }

    if !policy.allow_tag_all && (req.tag_all || text_triggers_tag_all(&text)) {
        state
            .quick_connect
            .record_event(
                "zalo_send_denied",
                Some(&policy.channel_id),
                None,
                Some(&policy.name),
                Some(&ip),
                Some(&format!("tag_all denied thread_id={thread_id}")),
            )
            .await;
        return json_error(
            StatusCode::FORBIDDEN,
            "Kênh kết nối này không được phép dùng @All (tag_all)",
        );
    }

    if !policy.is_group_allowed(&thread_id) {
        state
            .quick_connect
            .record_event(
                "zalo_send_denied",
                Some(&policy.channel_id),
                None,
                Some(&policy.name),
                Some(&ip),
                Some(&format!("group not allowed thread_id={thread_id}")),
            )
            .await;
        return json_error(
            StatusCode::FORBIDDEN,
            format!("Kênh kết nối này không có quyền gửi vào nhóm Zalo '{thread_id}'"),
        );
    }

    let permit = match state
        .quick_connect
        .reserve_send_quota(&policy.channel_id)
        .await
    {
        Ok(p) => p,
        Err(err) => {
            if err.status == 403 {
                state
                    .quick_connect
                    .record_event(
                        "zalo_send_denied",
                        Some(&policy.channel_id),
                        None,
                        Some(&policy.name),
                        Some(&ip),
                        Some(&err.message),
                    )
                    .await;
            }
            return qc_error_response(err);
        }
    };

    let Some(conn) = state.quick_connect.connectors_state() else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Connector Zalo chưa sẵn sàng",
        );
    };

    let send_req = ZaloSendRequest {
        thread_id: thread_id.clone(),
        text,
        account_id: req.account_id,
        tag_all: req.tag_all,
        attachments,
    };

    let outcome = match send_zalo_group_message(&conn, send_req, Some(&policy)).await {
        Ok(o) => o,
        Err(ZaloSendError::BadInput(msg)) => {
            return json_error(StatusCode::UNPROCESSABLE_ENTITY, msg);
        }
        Err(ZaloSendError::Forbidden(msg)) => {
            state
                .quick_connect
                .record_event(
                    "zalo_send_denied",
                    Some(&policy.channel_id),
                    None,
                    Some(&policy.name),
                    Some(&ip),
                    Some(&msg),
                )
                .await;
            return json_error(StatusCode::FORBIDDEN, msg);
        }
        Err(ZaloSendError::NotFound(msg)) => {
            return json_error(StatusCode::NOT_FOUND, msg);
        }
        Err(ZaloSendError::Unavailable(msg)) => {
            return json_error(StatusCode::SERVICE_UNAVAILABLE, msg);
        }
        Err(ZaloSendError::Upstream(msg)) => {
            return json_error(StatusCode::BAD_GATEWAY, msg);
        }
    };

    if let Err(err) = permit.commit(Some(&ip)).await {
        warn!(error = %err, channel_id = %policy.channel_id, "failed to persist quick-connect send counters");
    }

    let response_json = json!({
        "ok": true,
        "deduplicated": false,
        "delivery_id": outcome.delivery_id,
        "channel": outcome.channel,
        "account_id": outcome.account_id,
        "thread_id": outcome.thread_id,
        "group_name": outcome.group_name,
        "tag_all": outcome.tag_all,
        "sent_parts": outcome.sent_parts,
        "attachments_sent": outcome.attachments_sent,
        "msg_id": outcome.msg_id,
    });

    if let Err(err) = state
        .quick_connect
        .save_idempotency(&policy.channel_id, &idem_key, &response_json)
        .await
    {
        warn!(error = %err, channel_id = %policy.channel_id, "failed to save quick-connect idempotency record");
    }

    let detail = zalo_sent_audit_detail(&outcome.thread_id, &outcome.delivery_id);
    state
        .quick_connect
        .record_event(
            "zalo_sent",
            Some(&policy.channel_id),
            None,
            Some(&policy.name),
            Some(&ip),
            Some(&detail),
        )
        .await;

    (StatusCode::OK, Json(response_json)).into_response()
}

// ============================================================================
// Generic Zalo action routes (`/connect/zalo/capabilities`, `/connect/zalo/call`)
// ============================================================================

fn zalo_error_response(err: ZaloSendError) -> Response {
    match err {
        ZaloSendError::BadInput(msg) => json_error(StatusCode::UNPROCESSABLE_ENTITY, msg),
        ZaloSendError::Forbidden(msg) => json_error(StatusCode::FORBIDDEN, msg),
        ZaloSendError::NotFound(msg) => json_error(StatusCode::NOT_FOUND, msg),
        ZaloSendError::Unavailable(msg) => json_error(StatusCode::SERVICE_UNAVAILABLE, msg),
        ZaloSendError::Upstream(msg) => json_error(StatusCode::BAD_GATEWAY, msg),
    }
}

#[derive(Debug, Default, Deserialize)]
struct ConnectZaloCapabilitiesQuery {
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    include_samples: bool,
}

/// `proactive` is deliberately absent: the server always passes `true`.
#[derive(Debug, Deserialize)]
struct ConnectZaloCallBody {
    #[serde(default)]
    action: String,
    #[serde(default)]
    args: Option<Vec<Value>>,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    idempotency_key: Option<String>,
}

/// Records one generic-call audit event; detail never carries args, keys or message text.
#[allow(clippy::too_many_arguments)]
async fn record_zalo_call_event(
    state: &WebRouteState,
    event: &str,
    policy: &QuickConnectPolicy,
    ip: &str,
    action: &str,
    kind: Option<ZaloActionKind>,
    account_id: Option<&str>,
    reason: Option<&str>,
) {
    // Bound the client-supplied name so the audit log cannot be flooded.
    let action_log: String = action.chars().take(100).collect();
    let detail = zalo_call_audit_detail(&action_log, kind, account_id, reason);
    state
        .quick_connect
        .record_event(
            event,
            Some(&policy.channel_id),
            None,
            Some(&policy.name),
            Some(ip),
            Some(&detail),
        )
        .await;
}

async fn handle_connect_zalo_capabilities(
    State(state): State<WebRouteState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    Query(query): Query<ConnectZaloCapabilitiesQuery>,
) -> Response {
    let ip = extract_client_ip(&headers, connect_info);
    let (policy, _) = match authenticate_connect_channel(&state, &headers, &ip).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if policy.global_paused {
        return json_error(StatusCode::FORBIDDEN, "Quick Connect đang tạm dừng toàn cục");
    }
    if !policy.mode.allows_zalo() {
        return json_error(
            StatusCode::FORBIDDEN,
            "Kênh kết nối này chỉ cho phép chat, không có quyền dùng hàm Zalo",
        );
    }

    let Some(conn) = state.quick_connect.connectors_state() else {
        return json_error(StatusCode::SERVICE_UNAVAILABLE, "Connector Zalo chưa sẵn sàng");
    };
    let catalog = match fetch_zalo_catalog(&conn).await {
        Ok(c) => c,
        Err(err) => return zalo_error_response(err),
    };

    let mut result = filter_zalo_catalog(
        &catalog,
        query.category.as_deref(),
        query.kind.as_deref(),
        query.query.as_deref(),
        query.include_samples,
    );
    let scope_ok = check_call_group_scope(&policy).is_ok();
    if let Some(actions) = result.get_mut("actions").and_then(Value::as_array_mut) {
        for item in actions.iter_mut() {
            let kind = ZaloActionKind::from_catalog(item.get("kind").and_then(Value::as_str));
            if let Some(obj) = item.as_object_mut() {
                obj.insert(
                    "allowed".to_string(),
                    Value::Bool(scope_ok && policy.allows_kind(kind)),
                );
            }
        }
    }
    if let Some(obj) = result.as_object_mut() {
        obj.insert("allowed_kinds".to_string(), json!(policy.allowed_kinds()));
    }
    (StatusCode::OK, Json(result)).into_response()
}

async fn handle_connect_zalo_call(
    State(state): State<WebRouteState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    body: Bytes,
) -> Response {
    // 1. Authenticate the channel key.
    let ip = extract_client_ip(&headers, connect_info);
    let (policy, _) = match authenticate_connect_channel(&state, &headers, &ip).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    // 2. Parse body.
    let req: ConnectZaloCallBody = match parse_json(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let action = req.action.trim().to_string();
    let account_id = req
        .account_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // 3. Global pause.
    if policy.global_paused {
        record_zalo_call_event(&state, "zalo_call_denied", &policy, &ip, &action, None, account_id, Some("global_paused")).await;
        return json_error(StatusCode::FORBIDDEN, "Quick Connect đang tạm dừng toàn cục");
    }
    // 4. Chat-only key.
    if !policy.mode.allows_zalo() {
        record_zalo_call_event(&state, "zalo_call_denied", &policy, &ip, &action, None, account_id, Some("mode chat_only")).await;
        return json_error(
            StatusCode::FORBIDDEN,
            "Kênh kết nối này chỉ cho phép chat, không có quyền dùng hàm Zalo",
        );
    }
    // 5. Missing action.
    if action.is_empty() {
        record_zalo_call_event(&state, "zalo_call_denied", &policy, &ip, &action, None, account_id, Some("missing action")).await;
        return json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Thiếu tên hàm Zalo API (action).",
        );
    }
    // 6. Forbidden session-internal functions.
    if is_forbidden_zca_action(&action) {
        record_zalo_call_event(&state, "zalo_call_denied", &policy, &ip, &action, None, account_id, Some("forbidden action")).await;
        return json_error(
            StatusCode::FORBIDDEN,
            format!("Hàm Zalo API '{action}' bị chặn vì lý do bảo mật phiên đăng nhập."),
        );
    }
    // 7. Group scope: positional args hide the target group, so only all-groups keys may call.
    if let Err(err) = check_call_group_scope(&policy) {
        record_zalo_call_event(&state, "zalo_call_denied", &policy, &ip, &action, None, account_id, Some("group scope")).await;
        return qc_error_response(err);
    }

    // 8. Catalog lookup: kind and canonical name come from the connector, never the client.
    let Some(conn) = state.quick_connect.connectors_state() else {
        return json_error(StatusCode::SERVICE_UNAVAILABLE, "Connector Zalo chưa sẵn sàng");
    };
    let catalog = match fetch_zalo_catalog(&conn).await {
        Ok(c) => c,
        Err(err) => return zalo_error_response(err),
    };
    let Some(entry) = find_catalog_action(&catalog, &action) else {
        record_zalo_call_event(&state, "zalo_call_denied", &policy, &ip, &action, None, account_id, Some("unknown action")).await;
        return json_error(
            StatusCode::NOT_FOUND,
            format!(
                "Không có hàm Zalo '{action}' trong danh mục. Dùng 'cnb-zalo capabilities' để tra tên đúng."
            ),
        );
    };
    let canonical = entry
        .get("action")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&action)
        .to_string();
    let kind = ZaloActionKind::from_catalog(entry.get("kind").and_then(Value::as_str));
    let category = entry.get("category").cloned().unwrap_or(Value::Null);

    // 9. Per-key kind permission.
    if let Err(err) = check_action_kind(&policy, &canonical, kind) {
        record_zalo_call_event(&state, "zalo_call_denied", &policy, &ip, &canonical, Some(kind), account_id, Some("kind not allowed")).await;
        return qc_error_response(err);
    }

    // 10. write/send: idempotency + quota.
    let mutating = kind != ZaloActionKind::Read;
    let mut guard = None;
    if mutating {
        let Some(idem_key) = extract_idempotency_key(&headers, req.idempotency_key.as_deref())
        else {
            record_zalo_call_event(&state, "zalo_call_denied", &policy, &ip, &canonical, Some(kind), account_id, Some("missing idempotency key")).await;
            return json_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Thiếu hoặc sai Idempotency-Key (bắt buộc 1..=128 ký tự qua header Idempotency-Key hoặc field idempotency_key)",
            );
        };
        match state
            .quick_connect
            .check_idempotency(&policy.channel_id, &idem_key)
            .await
        {
            Ok(Some(cached)) => return (StatusCode::OK, Json(cached)).into_response(),
            Ok(None) => {}
            Err(err) => return qc_error_response(err),
        }
        let permit = match state
            .quick_connect
            .reserve_send_quota(&policy.channel_id)
            .await
        {
            Ok(p) => p,
            Err(err) => {
                if err.status == 403 || err.status == 429 {
                    record_zalo_call_event(&state, "zalo_call_denied", &policy, &ip, &canonical, Some(kind), account_id, Some(&err.message)).await;
                }
                return qc_error_response(err);
            }
        };
        guard = Some((idem_key, permit));
    }

    // 11. Execute by canonical name; proactive is always true server-side.
    let args = req.args.unwrap_or_default();
    let resp = match execute_zalo_action_core(&conn, account_id, &canonical, args, true).await {
        Ok(v) => v,
        Err(err) => {
            if mutating {
                let reason = match &err {
                    ZaloSendError::BadInput(_) => "bad_input",
                    ZaloSendError::Forbidden(_) => "forbidden",
                    ZaloSendError::NotFound(_) => "not_found",
                    ZaloSendError::Unavailable(_) => "unavailable",
                    ZaloSendError::Upstream(_) => "upstream",
                };
                record_zalo_call_event(&state, "zalo_call_failed", &policy, &ip, &canonical, Some(kind), account_id, Some(reason)).await;
            }
            return zalo_error_response(err);
        }
    };

    let account_out = resp
        .get("account_id")
        .cloned()
        .filter(|v| !v.is_null())
        .unwrap_or_else(|| account_id.map_or(Value::Null, |a| json!(a)));
    let response_json = json!({
        "ok": true,
        "deduplicated": false,
        "action": canonical,
        "kind": kind.as_str(),
        "category": category,
        "account_id": account_out,
        "result": resp,
    });

    // 12. write/send: commit quota, save idempotency, audit.
    if let Some((idem_key, permit)) = guard {
        if let Err(err) = permit.commit(Some(&ip)).await {
            warn!(error = %err, channel_id = %policy.channel_id, "failed to persist quick-connect call counters");
        }
        if let Err(err) = state
            .quick_connect
            .save_idempotency(&policy.channel_id, &idem_key, &response_json)
            .await
        {
            warn!(error = %err, channel_id = %policy.channel_id, "failed to save quick-connect idempotency record");
        }
        let account_log = account_out.as_str().map(str::to_string);
        record_zalo_call_event(&state, "zalo_call", &policy, &ip, &canonical, Some(kind), account_log.as_deref().or(account_id), None).await;
    }

    (StatusCode::OK, Json(response_json)).into_response()
}
