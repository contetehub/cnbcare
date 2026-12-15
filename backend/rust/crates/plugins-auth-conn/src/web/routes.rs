//! HTTP routes for the `web` plugin:
//! - Public hook routes (`/v1/hooks/web`): `GET /state`, `POST /setup`, `POST /login`
//! - Admin routes (`/v1/plugins/web`): `GET /me`, `POST /password`,
//!   `GET /api-keys`, `POST /api-keys`, `DELETE /api-keys/:key_id`

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration as StdDuration, Instant};

use agent_proto::Principal;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use bytes::Bytes;
use chrono::{DateTime, Duration, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tracing::{error, info};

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

/// Sliding-window rate limiter matching Python's `WindowLimiter`.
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

pub fn public_routes(directory: Arc<Directory>, lifetime: Duration) -> Router {
    let state = WebRouteState {
        directory,
        lifetime,
        failures: Arc::new(WindowLimiter::new(LOGIN_FAILURES, LOGIN_WINDOW_S)),
    };
    Router::new()
        .route("/state", get(handle_state))
        .route("/setup", post(handle_setup))
        .route("/login", post(handle_login))
        .with_state(state)
}

pub fn admin_routes(directory: Arc<Directory>, lifetime: Duration) -> Router {
    let state = WebRouteState {
        directory,
        lifetime,
        failures: Arc::new(WindowLimiter::new(LOGIN_FAILURES, LOGIN_WINDOW_S)),
    };
    Router::new()
        .route("/me", get(handle_me))
        .route("/password", post(handle_change_password))
        .route("/api-keys", get(handle_list_api_keys).post(handle_create_api_key))
        .route("/api-keys/:key_id", delete(handle_delete_api_key))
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
