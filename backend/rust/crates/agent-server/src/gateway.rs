//! HTTP & SSE gateway built on `axum` 0.7.
//!
//! Provides bearer-token authentication (`Gate` + per-IP `WindowLimiter`), per-route custom
//! body size enforcement (413), chat & SSE streaming endpoints, dashboard activity & admin
//! CRUD endpoints, static plugin UI serving (`/ui/:plugin/*`), and dynamic plugin route
//! dispatch (`/v1/plugins/:plugin/*` and `/v1/hooks/:plugin/*`) preserving `OriginalUri`
//! and `Principal`.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};

use agent_proto::{Block, InboundMessage, IngressRow, Principal, Role, ToolSpecMeta};
use axum::body::{to_bytes, Body};
use axum::extract::{ConnectInfo, DefaultBodyLimit, OriginalUri, Path, Query, Request, State};
use axum::http::uri::PathAndQuery;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response, Sse};
use axum::routing::{get, patch, post, put};
use axum::{Extension, Json, Router};
use regex::Regex;
use runtime_cases_plugins::{
    case_to_json, PluginError, PluginErrorKind, PluginManager, PluginUi, RouteKind, MAX_ZIP_BYTES,
    UI_PREFIX,
};
use runtime_dispatch::{
    build_chat_sse_stream, extract_reply, is_finished, StreamObserver, DEFAULT_HEARTBEAT_S,
    STATUS_DONE,
};
use runtime_store::{ModelAdminError, SettingsError};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use tower::ServiceExt;
use tracing::warn;
use uuid::Uuid;

use crate::runtime::AppRuntime;

pub const CHANNEL: &str = "http";
pub const SCOPE_CHAT: &str = "chat";
pub const SCOPE_ADMIN: &str = "admin";
pub const ADMIN_FAILURES_PER_WINDOW: usize = 5;
pub const ADMIN_FAILURE_WINDOW_S: f64 = 60.0;
pub const HOOK_CALLS_PER_WINDOW: usize = 120;
pub const HOOK_WINDOW_S: f64 = 60.0;
pub const PLUGIN_ROUTES_PREFIX: &str = "/v1/plugins";
pub const PLUGIN_HOOKS_PREFIX: &str = "/v1/hooks";
pub const ZIP_INSTALL_PATH: &str = "/v1/admin/plugins/install/zip";
pub const CONNECT_ZALO_SEND_HOOK_PATH: &str = "/v1/hooks/web/connect/zalo/send";
pub const MIN_TOKEN_CHARS: usize = 32;
pub const MAX_BODY_BYTES: usize = 64 * 1024;
pub const MAX_HOOK_BODY_BYTES: usize = 1_048_576;
pub const MAX_CONNECT_ZALO_SEND_BYTES: usize = 32 * 1024 * 1024;
pub const DEFAULT_WAIT_S: f64 = 60.0;
pub const MAX_DELETE_SESSIONS: usize = 100;

fn entry_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[0-9a-f]{32}$").expect("valid entry id regex"))
}

fn tool_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9_.-]{1,64}$").expect("valid tool name regex"))
}

fn error_status_for(kind: &str) -> StatusCode {
    match kind {
        "rate_limit" => StatusCode::TOO_MANY_REQUESTS,
        "transient" | "empty_response" => StatusCode::SERVICE_UNAVAILABLE,
        "context_overflow" | "auth" | "config" => StatusCode::BAD_GATEWAY,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

// ============================================================================
// GatewaySettings, WindowLimiter & Gate
// ============================================================================

#[derive(Debug, Clone)]
pub struct GatewaySettings {
    pub token: Option<String>,
    pub admin_token: Option<String>,
    pub wait_s: f64,
}

impl Default for GatewaySettings {
    fn default() -> Self {
        Self {
            token: None,
            admin_token: None,
            wait_s: DEFAULT_WAIT_S,
        }
    }
}

impl GatewaySettings {
    pub fn validate(&self) -> anyhow::Result<()> {
        for (name, val) in [("token", &self.token), ("admin_token", &self.admin_token)] {
            if let Some(v) = val {
                if v.len() < MIN_TOKEN_CHARS {
                    anyhow::bail!("{name} must have at least {MIN_TOKEN_CHARS} characters");
                }
            }
        }
        if let (Some(tok), Some(adm)) = (&self.token, &self.admin_token) {
            if constant_time_eq(tok.as_bytes(), adm.as_bytes()) {
                anyhow::bail!("admin_token must differ from token");
            }
        }
        Ok(())
    }
}

/// Sliding-window per-IP rate limiter (failed auth attempts & webhook calls).
pub struct WindowLimiter {
    limit: usize,
    window: Duration,
    events: StdMutex<HashMap<String, VecDeque<Instant>>>,
}

impl WindowLimiter {
    pub fn new(limit: usize, window_s: f64) -> Self {
        Self {
            limit,
            window: Duration::from_secs_f64(window_s.max(0.1)),
            events: StdMutex::new(HashMap::new()),
        }
    }

    pub fn blocked(&self, client: &str, now: Instant) -> bool {
        let mut map = self.events.lock().expect("window limiter lock poisoned");
        let Some(queue) = map.get_mut(client) else {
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
            map.remove(client);
            return false;
        }
        queue.len() >= self.limit
    }

    pub fn count(&self, client: &str, now: Instant) {
        let mut map = self.events.lock().expect("window limiter lock poisoned");
        map.entry(client.to_string()).or_default().push_back(now);
    }
}

/// Bearer-token authentication gate backed by optional fixed tokens and enabled plugin authenticators.
pub struct Gate {
    fixed: Vec<(Vec<u8>, Principal)>,
    plugins: Arc<PluginManager>,
    failures: WindowLimiter,
}

impl Gate {
    pub fn new(settings: &GatewaySettings, plugins: Arc<PluginManager>) -> Self {
        let mut fixed = Vec::new();
        if let Some(ref tok) = settings.token {
            fixed.push((
                tok.as_bytes().to_vec(),
                Principal {
                    subject: "service".to_string(),
                    scopes: vec![SCOPE_CHAT.to_string()],
                },
            ));
        }
        if let Some(ref adm) = settings.admin_token {
            fixed.push((
                adm.as_bytes().to_vec(),
                Principal {
                    subject: "admin".to_string(),
                    scopes: vec![SCOPE_CHAT.to_string(), SCOPE_ADMIN.to_string()],
                },
            ));
        }
        Self {
            fixed,
            plugins,
            failures: WindowLimiter::new(ADMIN_FAILURES_PER_WINDOW, ADMIN_FAILURE_WINDOW_S),
        }
    }

    async fn resolve_principal(&self, auth_header: Option<&str>) -> Option<Principal> {
        let raw = auth_header?;
        let (scheme, rest) = raw.split_once(' ')?;
        let token = rest.trim();
        if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() {
            return None;
        }
        let given = token.as_bytes();
        for (wanted, principal) in &self.fixed {
            if constant_time_eq(given, wanted) {
                return Some(principal.clone());
            }
        }
        let authenticators = self.plugins.host().contributions().authenticators;
        for auth in authenticators {
            if let Some(found) = auth.authenticate(token).await {
                return Some(found);
            }
        }
        None
    }

    async fn admit(&self, client: &str, headers: &HeaderMap, scope: &str) -> Result<Principal, Response> {
        let now = Instant::now();
        if self.failures.blocked(client, now) {
            return Err(auth_error(
                StatusCode::TOO_MANY_REQUESTS,
                "too many failed attempts; try again later",
            ));
        }
        let auth_header = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok());
        let Some(principal) = self.resolve_principal(auth_header).await else {
            self.failures.count(client, now);
            return Err(auth_error(
                StatusCode::UNAUTHORIZED,
                "a valid bearer token is required",
            ));
        };
        if !principal.scopes.iter().any(|s| s == scope) {
            return Err(auth_error(
                StatusCode::FORBIDDEN,
                &format!("this token may not use the {scope} routes"),
            ));
        }
        Ok(principal)
    }
}

fn auth_error(status: StatusCode, detail: &str) -> Response {
    let mut resp = (status, Json(json!({ "detail": detail }))).into_response();
    if status == StatusCode::UNAUTHORIZED {
        resp.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Bearer"),
        );
    }
    resp
}

fn client_ip(req: &Request) -> String {
    if let Some(ConnectInfo(addr)) = req.extensions().get::<ConnectInfo<SocketAddr>>() {
        return addr.ip().to_string();
    }
    if let Some(xff) = req
        .headers()
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
    {
        if let Some(first) = xff.split(',').next().map(str::trim).filter(|s| !s.is_empty()) {
            return first.to_string();
        }
    }
    "unknown".to_string()
}

fn is_admin(principal: &Principal) -> bool {
    principal.scopes.iter().any(|s| s == SCOPE_ADMIN)
}

fn quick_connect_channel_of(principal: &Principal) -> Option<String> {
    let rest = principal.subject.strip_prefix("qconnect:")?;
    let cid = rest.trim();
    if !cid.is_empty()
        && cid.len() <= 32
        && cid
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        Some(format!("qc-{cid}"))
    } else {
        None
    }
}

/// Resolves the optional `sub_channel` of a chat request into the channel `http-<sub>`.
/// Only a principal with the admin scope (dashboard sign-in or the admin token) may use it; a Quick Connect key or
/// an API key that sends one is refused (403), never silently ignored. The gateway only joins the name: which
/// virtual staff serves the channel is decided by the role table, not here (H1).
fn sub_channel_of(sub: Option<&str>, principal: &Principal) -> Result<Option<String>, Response> {
    let Some(sub) = sub else {
        return Ok(None);
    };
    let well_formed = !sub.is_empty()
        && sub.len() <= 16
        && sub.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    if !well_formed {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "invalid",
            "sub_channel must be 1 to 16 characters of a-z and 0-9",
            None,
        ));
    }
    if !is_admin(principal) || quick_connect_channel_of(principal).is_some() {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "sub_channel is only for a signed-in dashboard admin",
            None,
        ));
    }
    Ok(Some(format!("{CHANNEL}-{sub}")))
}

/// Refuses (404) a `http-<sub>` channel that no virtual staff declares by its exact name, so `ops2` cannot ride the
/// `http-ops` prefix and `abc` cannot fall back to the default staff. Runs only after [`sub_channel_of`] has checked
/// the shape (400) and the permission (403), so a caller without the right cannot probe channel names. The gateway
/// asks the role table only; it never knows staff or plugin names (H1).
fn ensure_channel_served(state: &GatewayState, channel: Option<&str>) -> Result<(), Response> {
    let Some(ch) = channel else {
        return Ok(());
    };
    let served = state
        .runtime
        .live
        .current()
        .roles
        .as_deref()
        .is_some_and(|t| t.has_exact_channel(ch));
    if served {
        Ok(())
    } else {
        Err(api_error(
            StatusCode::NOT_FOUND,
            "not_found",
            "no virtual staff serves this sub_channel",
            None,
        ))
    }
}

// ============================================================================
// Gateway State & Router Builder
// ============================================================================

#[derive(Clone)]
pub struct GatewayState {
    pub runtime: Arc<AppRuntime>,
    pub settings: GatewaySettings,
    pub gate: Arc<Gate>,
    pub hook_limiter: Arc<WindowLimiter>,
    pub plugin_ui: Arc<PluginUi>,
}

/// Builds the complete Axum 0.7 HTTP/SSE gateway router.
pub fn build_router(runtime: Arc<AppRuntime>, settings: GatewaySettings) -> anyhow::Result<Router> {
    settings.validate()?;
    let gate = Arc::new(Gate::new(&settings, Arc::clone(&runtime.plugin_manager)));
    let hook_limiter = Arc::new(WindowLimiter::new(HOOK_CALLS_PER_WINDOW, HOOK_WINDOW_S));
    let plugin_ui = Arc::new(PluginUi::new(Arc::clone(&runtime.plugin_manager)));

    let state = GatewayState {
        runtime,
        settings,
        gate,
        hook_limiter,
        plugin_ui: Arc::clone(&plugin_ui),
    };

    // Chat-scoped routes (`chat` scope).
    let chat_routes = Router::new()
        .route("/v1/chat", post(handle_chat))
        .route("/v1/chat/stream", post(handle_chat_stream))
        .route("/v1/ingress/:ingress_id", get(handle_ingress))
        .route("/v1/conversations/reset", post(handle_reset))
        .route("/v1/sessions/:session_id", get(handle_session))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_chat_scope,
        ));

    let plugin_admin_service = Router::new()
        .fallback(handle_plugin_admin_nested)
        .with_state(state.clone());
    let plugin_hook_service = Router::new()
        .fallback(handle_plugin_hook_nested)
        .with_state(state.clone());

    // Admin-scoped routes (`admin` scope).
    let admin_routes = Router::new()
        // Activity
        .route("/v1/admin/sessions", get(handle_list_sessions))
        .route("/v1/admin/sessions/delete", post(handle_delete_sessions))
        .route(
            "/v1/admin/sessions/:session_id",
            get(handle_show_session).delete(handle_delete_session),
        )
        .route("/v1/admin/traces", get(handle_list_traces))
        .route("/v1/admin/traces/:turn_id", get(handle_show_trace))
        .route("/v1/admin/usage", get(handle_usage))
        // UI, jobs, channels
        .route("/v1/admin/ui", get(handle_admin_ui))
        .route("/v1/admin/jobs", get(handle_list_jobs))
        .route("/v1/admin/channels", get(handle_list_channels))
        // Settings & tools
        .route(
            "/v1/admin/settings",
            get(handle_show_settings)
                .patch(handle_patch_settings)
                .delete(handle_clear_settings),
        )
        .route("/v1/admin/tools", get(handle_list_tools))
        .route("/v1/admin/tools/:name", put(handle_switch_tool))
        // Cases
        .route("/v1/admin/cases", get(handle_list_cases))
        .route("/v1/admin/cases/:case_id", get(handle_show_case))
        .route("/v1/admin/cases/:case_id/wake", post(handle_wake_case))
        .route("/v1/admin/cases/:case_id/try", post(handle_try_case))
        // Model & entries
        .route(
            "/v1/admin/model",
            get(handle_show_model)
                .patch(handle_patch_model)
                .delete(handle_clear_model),
        )
        .route("/v1/admin/model/list", post(handle_list_provider_models))
        .route("/v1/admin/model/test", post(handle_test_model))
        .route(
            "/v1/admin/model/entries",
            get(handle_list_entries).post(handle_add_entry),
        )
        .route(
            "/v1/admin/model/entries/:entry_id",
            patch(handle_patch_entry).delete(handle_delete_entry),
        )
        .route(
            "/v1/admin/model/entries/:entry_id/use",
            post(handle_use_entry),
        )
        .route(
            "/v1/admin/model/entries/:entry_id/test",
            post(handle_test_entry),
        )
        // Plugins management
        .route("/v1/admin/plugins", get(handle_list_plugins))
        .route("/v1/admin/plugins/install", post(handle_install_plugin))
        .route(
            "/v1/admin/plugins/install/zip",
            post(handle_install_plugin_zip),
        )
        .route(
            "/v1/admin/plugins/:name",
            get(handle_show_plugin).delete(handle_uninstall_plugin),
        )
        .route("/v1/admin/plugins/:name/enable", post(handle_enable_plugin))
        .route(
            "/v1/admin/plugins/:name/disable",
            post(handle_disable_plugin),
        )
        .route(
            "/v1/admin/plugins/:name/settings",
            patch(handle_configure_plugin),
        )
        // Dynamic plugin admin routes
        .nest_service(PLUGIN_ROUTES_PREFIX, plugin_admin_service)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_admin_scope,
        ));

    // Open routes.
    let open_routes = Router::new()
        .route("/", get(handle_home))
        .route("/health", get(handle_health))
        .route("/ready", get(handle_ready))
        .nest_service(PLUGIN_HOOKS_PREFIX, plugin_hook_service);

    let app = open_routes
        .merge(chat_routes)
        .merge(admin_routes)
        .with_state(state.clone())
        .nest(UI_PREFIX, plugin_ui.router())
        .layer(middleware::from_fn_with_state(
            state,
            limit_body_middleware,
        ))
        .layer(DefaultBodyLimit::disable());

    Ok(app)
}

// ============================================================================
// Middlewares: Body Limit + Auth Scope Guards
// ============================================================================

fn body_limit_for(state: &GatewayState, path: &str) -> usize {
    let clean = if path.len() > 1 {
        path.trim_end_matches('/')
    } else {
        path
    };
    if clean == ZIP_INSTALL_PATH {
        return MAX_ZIP_BYTES;
    }
    if let Some(rest) = clean.strip_prefix(&format!("{PLUGIN_ROUTES_PREFIX}/")) {
        let plugin = rest.split('/').next().unwrap_or("");
        return state
            .runtime
            .plugin_host
            .max_body_kb(plugin)
            .saturating_mul(1024);
    }
    if clean == CONNECT_ZALO_SEND_HOOK_PATH {
        return MAX_CONNECT_ZALO_SEND_BYTES;
    }
    if clean.starts_with(&format!("{PLUGIN_HOOKS_PREFIX}/")) {
        return MAX_HOOK_BODY_BYTES;
    }
    MAX_BODY_BYTES
}

async fn limit_body_middleware(
    State(state): State<GatewayState>,
    req: Request,
    next: Next,
) -> Response {
    let limit = body_limit_for(&state, req.uri().path());
    if let Some(cl_val) = req.headers().get(header::CONTENT_LENGTH) {
        let valid = cl_val
            .to_str()
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok());
        match valid {
            Some(len) if len <= limit => {}
            _ => {
                return api_error(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "too_large",
                    &format!("the body may have at most {limit} bytes"),
                    None,
                );
            }
        }
    }

    // Also protect against chunked / missing Content-Length uploads exceeding `limit`.
    let method = req.method().clone();
    if matches!(
        method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    ) {
        let (parts, body) = req.into_parts();
        let bytes = match to_bytes(body, limit).await {
            Ok(b) => b,
            Err(_) => {
                return api_error(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "too_large",
                    &format!("the body may have at most {limit} bytes"),
                    None,
                );
            }
        };
        let rebuilt = Request::from_parts(parts, Body::from(bytes));
        return next.run(rebuilt).await;
    }

    next.run(req).await
}

async fn require_chat_scope(
    State(state): State<GatewayState>,
    mut req: Request,
    next: Next,
) -> Response {
    let ip = client_ip(&req);
    match state.gate.admit(&ip, req.headers(), SCOPE_CHAT).await {
        Ok(principal) => {
            req.extensions_mut().insert(principal);
            next.run(req).await
        }
        Err(resp) => resp,
    }
}

async fn require_admin_scope(
    State(state): State<GatewayState>,
    mut req: Request,
    next: Next,
) -> Response {
    let ip = client_ip(&req);
    match state.gate.admit(&ip, req.headers(), SCOPE_ADMIN).await {
        Ok(principal) => {
            req.extensions_mut().insert(principal);
            next.run(req).await
        }
        Err(resp) => resp,
    }
}

// ============================================================================
// Open Endpoints (`/`, `/health`, `/ready`, `/v1/hooks/:plugin*`)
// ============================================================================

async fn handle_home(State(state): State<GatewayState>) -> Response {
    let Some(name) = state.runtime.plugin_host.home() else {
        return api_error(
            StatusCode::NOT_FOUND,
            "not_found",
            "no dashboard: the web plugin is off",
            None,
        );
    };
    let target = format!("{}/{}/", UI_PREFIX.trim_start_matches('/'), name);
    let mut resp = Response::new(Body::empty());
    *resp.status_mut() = StatusCode::TEMPORARY_REDIRECT;
    if let Ok(val) = HeaderValue::from_str(&target) {
        resp.headers_mut().insert(header::LOCATION, val);
    }
    resp
}

async fn handle_health() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

async fn handle_ready(State(state): State<GatewayState>) -> Response {
    match sqlx::query("SELECT 1")
        .execute(state.runtime.db.pool())
        .await
    {
        Ok(_) => Json(json!({ "status": "ready" })).into_response(),
        Err(_) => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "not_ready",
            "the database is not reachable",
            None,
        ),
    }
}

fn extract_nested_plugin_name(path: &str) -> Option<String> {
    path.trim_start_matches('/')
        .split('/')
        .next()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

async fn handle_plugin_hook_nested(
    State(state): State<GatewayState>,
    mut req: Request,
) -> Response {
    let client = client_ip(&req);
    let now = Instant::now();
    if state.hook_limiter.blocked(&client, now) {
        return api_error(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "too many calls; slow down",
            None,
        );
    }
    state.hook_limiter.count(&client, now);

    preserve_original_uri(&mut req);
    strip_mount_prefix(&mut req, PLUGIN_HOOKS_PREFIX);

    let Some(plugin) = extract_nested_plugin_name(req.uri().path()) else {
        return api_error(
            StatusCode::NOT_FOUND,
            "not_found",
            "no such plugin route",
            None,
        );
    };

    let method = req.method().clone();
    let orig_path = req
        .extensions()
        .get::<OriginalUri>()
        .map(|o| o.0.path().to_string())
        .unwrap_or_else(|| req.uri().path().to_string());

    let resp = state
        .runtime
        .plugin_manager
        .dispatch_route_with(&plugin, RouteKind::Hooks, req, |router, req| async move {
            router.oneshot(req).await.unwrap_or_else(|e| match e {})
        })
        .await;

    if resp.status().is_server_error() {
        warn!(
            plugin = %plugin,
            method = %method,
            path = %orig_path,
            status = resp.status().as_u16(),
            "plugin hook route returned server error"
        );
    }
    resp
}

async fn handle_plugin_admin_nested(
    State(state): State<GatewayState>,
    mut req: Request,
) -> Response {
    preserve_original_uri(&mut req);
    strip_mount_prefix(&mut req, PLUGIN_ROUTES_PREFIX);

    let Some(plugin) = extract_nested_plugin_name(req.uri().path()) else {
        return api_error(
            StatusCode::NOT_FOUND,
            "not_found",
            "no such plugin route",
            None,
        );
    };

    let method = req.method().clone();
    let orig_path = req
        .extensions()
        .get::<OriginalUri>()
        .map(|o| o.0.path().to_string())
        .unwrap_or_else(|| req.uri().path().to_string());

    let resp = state
        .runtime
        .plugin_manager
        .dispatch_route_with(&plugin, RouteKind::Admin, req, |router, req| async move {
            router.oneshot(req).await.unwrap_or_else(|e| match e {})
        })
        .await;

    if resp.status().is_server_error() {
        warn!(
            plugin = %plugin,
            method = %method,
            path = %orig_path,
            status = resp.status().as_u16(),
            "plugin admin route returned server error"
        );
    }
    resp
}

/// Inserts `OriginalUri` into `req.extensions_mut()` if not already set so downstream
/// plugin routers (notably `ConnectorsPlugin` HMAC verification) always see the exact
/// original request URI before `/v1/hooks` or `/v1/plugins` and `/{plugin}` are stripped.
fn preserve_original_uri(req: &mut Request) {
    if req.extensions().get::<OriginalUri>().is_none() {
        let orig = req.uri().clone();
        req.extensions_mut().insert(OriginalUri(orig));
    }
}

fn strip_mount_prefix(req: &mut Request, mount_prefix: &str) {
    let orig = req.uri();
    let path = orig.path();
    let raw_stripped = match path.strip_prefix(mount_prefix) {
        Some(rest) if rest.is_empty() => "/",
        Some(rest) if rest.starts_with('/') => rest,
        _ => path,
    };
    let trimmed = raw_stripped.trim_end_matches('/');
    let stripped = if trimmed.is_empty() { "/" } else { trimmed };
    let mut pq = stripped.to_string();
    if let Some(q) = orig.query() {
        pq.push('?');
        pq.push_str(q);
    }
    if let Ok(new_pq) = pq.parse::<PathAndQuery>() {
        let mut parts = orig.clone().into_parts();
        parts.path_and_query = Some(new_pq);
        if let Ok(uri) = Uri::from_parts(parts) {
            *req.uri_mut() = uri;
        }
    }
}

// ============================================================================
// Chat Endpoints (`chat` scope)
// ============================================================================

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatRequestBody {
    message_id: String,
    user_id: String,
    #[serde(default)]
    conversation_id: Option<String>,
    text: String,
    /// Optional internal sub-channel: the turn runs on channel `http-<sub_channel>`. Dashboard admins only.
    #[serde(default)]
    sub_channel: Option<String>,
}

impl ChatRequestBody {
    fn validate(&self) -> Result<(), String> {
        let mid_len = self.message_id.chars().count();
        if mid_len == 0 || mid_len > 200 {
            return Err("message_id must be 1 to 200 characters".to_string());
        }
        let uid_len = self.user_id.chars().count();
        if uid_len == 0 || uid_len > 200 {
            return Err("user_id must be 1 to 200 characters".to_string());
        }
        if let Some(ref cid) = self.conversation_id {
            let cid_len = cid.chars().count();
            if cid_len == 0 || cid_len > 300 {
                return Err("conversation_id must be 1 to 300 characters".to_string());
            }
        }
        let text_len = self.text.chars().count();
        if text_len == 0 || text_len > 8000 {
            return Err("text must be 1 to 8000 characters".to_string());
        }
        Ok(())
    }

    fn to_inbound(&self) -> InboundMessage {
        InboundMessage {
            channel: CHANNEL.to_string(),
            conversation_id: self
                .conversation_id
                .clone()
                .unwrap_or_else(|| self.user_id.clone()),
            user_id: self.user_id.clone(),
            message_id: self.message_id.clone(),
            text: self.text.clone(),
            metadata: BTreeMap::new(),
            trusted: None,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResetRequestBody {
    user_id: String,
    #[serde(default)]
    conversation_id: Option<String>,
    /// Same meaning as in `ChatRequestBody`.
    #[serde(default)]
    sub_channel: Option<String>,
}

impl ResetRequestBody {
    fn validate(&self) -> Result<(), String> {
        let uid_len = self.user_id.chars().count();
        if uid_len == 0 || uid_len > 200 {
            return Err("user_id must be 1 to 200 characters".to_string());
        }
        if let Some(ref cid) = self.conversation_id {
            let cid_len = cid.chars().count();
            if cid_len == 0 || cid_len > 300 {
                return Err("conversation_id must be 1 to 300 characters".to_string());
            }
        }
        Ok(())
    }
}

async fn handle_chat(
    State(state): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    body: Result<Json<ChatRequestBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(req) = match body {
        Ok(b) => b,
        Err(err) => return api_error(StatusCode::UNPROCESSABLE_ENTITY, "invalid", &err.to_string(), None),
    };
    if let Err(msg) = req.validate() {
        return api_error(StatusCode::UNPROCESSABLE_ENTITY, "invalid", &msg, None);
    }
    let sub_ch = match sub_channel_of(req.sub_channel.as_deref(), &principal) {
        Ok(ch) => ch,
        Err(resp) => return resp,
    };
    if let Err(resp) = ensure_channel_served(&state, sub_ch.as_deref()) {
        return resp;
    }
    let mut inbound = req.to_inbound();
    if let Some(qc_ch) = quick_connect_channel_of(&principal) {
        inbound.channel = qc_ch;
        inbound.user_id = principal.subject.clone();
    } else if let Some(ch) = sub_ch {
        inbound.channel = ch;
    }
    let (record, _) = match state
        .runtime
        .dispatcher
        .accept(inbound, None, false)
        .await
    {
        Ok(pair) => pair,
        Err(err) => {
            warn!(error = %err, "failed accepting chat message");
            return api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None);
        }
    };
    let waited = match state
        .runtime
        .dispatcher
        .wait(record.id, Duration::from_secs_f64(state.settings.wait_s))
        .await
    {
        Ok(rec) => rec,
        Err(err) => {
            warn!(ingress_id = record.id, error = %err, "failed waiting for chat reply");
            return api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), Some(record.id));
        }
    };
    answer_record(&waited)
}

async fn handle_chat_stream(
    State(state): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    body: Result<Json<ChatRequestBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(req) = match body {
        Ok(b) => b,
        Err(err) => return api_error(StatusCode::UNPROCESSABLE_ENTITY, "invalid", &err.to_string(), None),
    };
    if let Err(msg) = req.validate() {
        return api_error(StatusCode::UNPROCESSABLE_ENTITY, "invalid", &msg, None);
    }
    let sub_ch = match sub_channel_of(req.sub_channel.as_deref(), &principal) {
        Ok(ch) => ch,
        Err(resp) => return resp,
    };
    if let Err(resp) = ensure_channel_served(&state, sub_ch.as_deref()) {
        return resp;
    }
    let mut inbound = req.to_inbound();
    if let Some(qc_ch) = quick_connect_channel_of(&principal) {
        inbound.channel = qc_ch;
        inbound.user_id = principal.subject.clone();
    } else if let Some(ch) = sub_ch {
        inbound.channel = ch;
    }
    let (observer, receiver) = StreamObserver::channel();
    let (record, created) = match state
        .runtime
        .dispatcher
        .accept(inbound, Some(observer), false)
        .await
    {
        Ok(pair) => pair,
        Err(err) => {
            warn!(error = %err, "failed accepting streaming chat message");
            return api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None);
        }
    };

    let watcher = Arc::new(state.runtime.dispatcher.clone());
    let stream = build_chat_sse_stream(watcher, receiver, record, !created, DEFAULT_HEARTBEAT_S);
    let mut resp = Sse::new(stream).into_response();
    let headers = resp.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(
        header::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    resp
}

async fn handle_ingress(
    State(state): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    Path(ingress_id): Path<i64>,
) -> Response {
    let record = match state.runtime.dispatcher.get_record(ingress_id).await {
        Ok(r) => r,
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None),
    };
    let Some(rec) = record else {
        return api_error(StatusCode::NOT_FOUND, "not_found", "no such message", None);
    };
    let allowed = match quick_connect_channel_of(&principal) {
        Some(qc_ch) => rec.channel == qc_ch,
        None => rec.channel == CHANNEL,
    } || is_admin(&principal);
    if !allowed {
        return api_error(StatusCode::NOT_FOUND, "not_found", "no such message", None);
    }
    Json(ingress_status_json(&rec)).into_response()
}

async fn handle_reset(
    State(state): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    body: Result<Json<ResetRequestBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(req) = match body {
        Ok(b) => b,
        Err(err) => return api_error(StatusCode::UNPROCESSABLE_ENTITY, "invalid", &err.to_string(), None),
    };
    if let Err(msg) = req.validate() {
        return api_error(StatusCode::UNPROCESSABLE_ENTITY, "invalid", &msg, None);
    }
    let conv_id = req.conversation_id.as_deref().unwrap_or(&req.user_id);
    let sub_ch = match sub_channel_of(req.sub_channel.as_deref(), &principal) {
        Ok(ch) => ch,
        Err(resp) => return resp,
    };
    if let Err(resp) = ensure_channel_served(&state, sub_ch.as_deref()) {
        return resp;
    }
    let ch = quick_connect_channel_of(&principal)
        .or(sub_ch)
        .unwrap_or_else(|| CHANNEL.to_string());
    match state.runtime.dispatcher.reset(&ch, conv_id).await {
        Ok(session_id) => Json(json!({ "session_id": session_id })).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None),
    }
}

async fn handle_session(
    State(state): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    Path(session_id): Path<String>,
) -> Response {
    let agent_name = state.runtime.dispatcher.agent_name();
    let allowed = match quick_connect_channel_of(&principal) {
        Some(qc_ch) => session_id.starts_with(&format!("{agent_name}:{qc_ch}:")),
        None => session_id.starts_with(&format!("{agent_name}:{CHANNEL}:")),
    } || is_admin(&principal);
    if !allowed {
        return api_error(StatusCode::NOT_FOUND, "not_found", "no such session", None);
    }
    let messages = match state
        .runtime
        .dispatcher
        .store()
        .load(&state.runtime.tenant_id, &session_id)
        .await
    {
        Ok(m) => m,
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None),
    };
    if messages.is_empty() {
        return api_error(StatusCode::NOT_FOUND, "not_found", "no such session", None);
    }
    let items: Vec<Value> = messages
        .iter()
        .map(|m| {
            let role = match m.role {
                Role::User => "user",
                Role::Assistant => "assistant",
                Role::Tool => "tool",
            };
            let tools: Vec<&str> = m
                .blocks
                .iter()
                .filter_map(|b| match b {
                    Block::ToolUse { name, .. } => Some(name.as_str()),
                    _ => None,
                })
                .collect();
            json!({
                "role": role,
                "text": m.text(),
                "tools": tools,
            })
        })
        .collect();
    Json(json!({
        "session_id": session_id,
        "messages": items,
    }))
    .into_response()
}

fn ingress_status_json(record: &IngressRow) -> Value {
    let mut obj = Map::new();
    obj.insert("ingress_id".into(), json!(record.id));
    obj.insert("session_id".into(), json!(record.session_id));
    obj.insert("status".into(), json!(record.status));
    obj.insert("attempts".into(), json!(record.attempts));
    if let Some(reply) = extract_reply(record) {
        obj.insert("reply".into(), reply.to_json());
    }
    if let Some(ref kind) = record.error_kind {
        obj.insert("error_kind".into(), json!(kind));
    }
    if let Some(ref delivery) = record.delivery {
        obj.insert(
            "delivery".into(),
            json!({
                "status": delivery,
                "attempts": record.delivery_attempts,
                "parts_sent": record.delivered_parts,
                "error": record.delivery_error,
            }),
        );
    }
    Value::Object(obj)
}

fn answer_record(record: &IngressRow) -> Response {
    if record.status == STATUS_DONE {
        if let Some(reply) = extract_reply(record) {
            let mut obj = match reply.to_json() {
                Value::Object(m) => m,
                _ => Map::new(),
            };
            obj.insert("ingress_id".into(), json!(record.id));
            obj.insert("session_id".into(), json!(record.session_id));
            return Json(Value::Object(obj)).into_response();
        }
    }
    if !is_finished(record) {
        let mut resp = (
            StatusCode::ACCEPTED,
            Json(json!({
                "ingress_id": record.id,
                "session_id": record.session_id,
                "status": record.status,
            })),
        )
            .into_response();
        if let Ok(loc) = HeaderValue::from_str(&format!("/v1/ingress/{}", record.id)) {
            resp.headers_mut().insert(header::LOCATION, loc);
        }
        return resp;
    }
    let kind = record.error_kind.as_deref().unwrap_or("unknown");
    api_error(
        error_status_for(kind),
        kind,
        "the agent could not answer this message",
        Some(record.id),
    )
}

// ============================================================================
// Admin Activity Endpoints
// ============================================================================

#[derive(Deserialize)]
struct SessionsQuery {
    #[serde(default)]
    channel: String,
    #[serde(default)]
    q: String,
    #[serde(default)]
    page: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteSessionsBody {
    session_ids: Vec<String>,
}

#[derive(Deserialize)]
struct TracesQuery {
    #[serde(default)]
    channel: String,
    #[serde(default)]
    session_id: String,
    #[serde(default)]
    errors_only: bool,
    #[serde(default)]
    page: i64,
}

#[derive(Deserialize)]
struct UsageQuery {
    #[serde(default = "default_usage_days")]
    days: i32,
}

fn default_usage_days() -> i32 {
    14
}

async fn handle_list_sessions(
    State(state): State<GatewayState>,
    Query(q): Query<SessionsQuery>,
) -> Response {
    let ch = if q.channel.is_empty() {
        None
    } else {
        Some(q.channel.as_str())
    };
    match state.runtime.activity.sessions(ch, &q.q, q.page).await {
        Ok(page) => Json(page).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None),
    }
}

async fn handle_show_session(
    State(state): State<GatewayState>,
    Path(session_id): Path<String>,
) -> Response {
    match state.runtime.activity.session(&session_id).await {
        Ok(Some(detail)) => Json(detail).into_response(),
        Ok(None) => api_error(StatusCode::NOT_FOUND, "not_found", "no such session", None),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None),
    }
}

async fn handle_delete_session(
    State(state): State<GatewayState>,
    Path(session_id): Path<String>,
) -> Response {
    match state.runtime.activity.delete_session(&session_id).await {
        Ok(true) => Json(json!({ "deleted": session_id })).into_response(),
        Ok(false) => api_error(StatusCode::NOT_FOUND, "not_found", "no such session", None),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None),
    }
}

async fn handle_delete_sessions(
    State(state): State<GatewayState>,
    body: Result<Json<DeleteSessionsBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(req) = match body {
        Ok(b) => b,
        Err(err) => return api_error(StatusCode::UNPROCESSABLE_ENTITY, "invalid", &err.to_string(), None),
    };
    if req.session_ids.is_empty() || req.session_ids.len() > MAX_DELETE_SESSIONS {
        return api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid",
            &format!("session_ids must have 1 to {MAX_DELETE_SESSIONS} entries"),
            None,
        );
    }
    let mut unique = Vec::with_capacity(req.session_ids.len());
    let mut seen = BTreeSet::new();
    for id in req.session_ids {
        let len = id.chars().count();
        if len == 0 || len > 300 {
            return api_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid",
                "session id must be 1 to 300 characters",
                None,
            );
        }
        if seen.insert(id.clone()) {
            unique.push(id);
        }
    }
    match state.runtime.activity.delete_sessions(&unique).await {
        Ok(count) => Json(json!({ "deleted": count })).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None),
    }
}

async fn handle_list_traces(
    State(state): State<GatewayState>,
    Query(q): Query<TracesQuery>,
) -> Response {
    let ch = if q.channel.is_empty() {
        None
    } else {
        Some(q.channel.as_str())
    };
    let sid = if q.session_id.is_empty() {
        None
    } else {
        Some(q.session_id.as_str())
    };
    match state
        .runtime
        .activity
        .turns(ch, sid, q.errors_only, q.page)
        .await
    {
        Ok(page) => Json(page).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None),
    }
}

async fn handle_show_trace(
    State(state): State<GatewayState>,
    Path(turn_id): Path<String>,
) -> Response {
    if Uuid::parse_str(&turn_id).is_err() {
        return api_error(StatusCode::NOT_FOUND, "not_found", "no such turn", None);
    }
    match state.runtime.activity.turn(&turn_id).await {
        Ok(Some(detail)) => Json(detail).into_response(),
        Ok(None) => api_error(StatusCode::NOT_FOUND, "not_found", "no such turn", None),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None),
    }
}

async fn handle_usage(
    State(state): State<GatewayState>,
    Query(q): Query<UsageQuery>,
) -> Response {
    match state.runtime.activity.usage(q.days).await {
        Ok(report) => Json(report).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None),
    }
}

// ============================================================================
// Admin UI, Jobs & Channels Endpoints
// ============================================================================

async fn handle_admin_ui(State(state): State<GatewayState>) -> Response {
    Json(state.plugin_ui.ui_descriptors()).into_response()
}

async fn handle_list_jobs(State(state): State<GatewayState>) -> Response {
    let jobs = state.runtime.plugin_manager.list_jobs().await;
    Json(json!({ "jobs": jobs })).into_response()
}

async fn handle_list_channels(State(state): State<GatewayState>) -> Response {
    let channels = state.runtime.channel_hub.status();
    Json(json!({ "channels": channels })).into_response()
}

// ============================================================================
// Admin Settings & Tools Endpoints
// ============================================================================

const ALLOWED_SETTINGS_KEYS: &[&str] = &[
    "timezone",
    "failure_reply",
    "persona",
    "rules",
    "memory_enabled",
    "memory_agent_chars",
    "memory_user_chars",
    "cases_enabled",
    "proactive_per_person_per_day",
    "tokens_per_session_per_day",
    "tokens_per_day",
    "max_steps",
    "max_output_tokens",
    "max_turn_s",
    "max_turn_tokens",
    "stop_after_repeats",
    "error_streak_stop",
    "compact_at",
    "keep_recent_ratio",
    "max_parallel_tools",
    "max_tool_calls_per_step",
    "variables",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolSwitchBody {
    enabled: Option<bool>,
}

fn plugin_tool_specs(state: &GatewayState) -> Vec<ToolSpecMeta> {
    state
        .runtime
        .plugin_host
        .contributions()
        .tools
        .iter()
        .map(|t| t.spec().clone())
        .collect()
}

fn map_settings_result(res: anyhow::Result<Value>) -> Response {
    match res {
        Ok(v) => Json(v).into_response(),
        Err(err) => {
            if let Some(se) = err.downcast_ref::<SettingsError>() {
                let status = if se.code == "unknown_tool" {
                    StatusCode::NOT_FOUND
                } else {
                    StatusCode::UNPROCESSABLE_ENTITY
                };
                return api_error(status, se.code, &se.message, None);
            }
            api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None)
        }
    }
}

async fn handle_show_settings(State(state): State<GatewayState>) -> Response {
    map_settings_result(state.runtime.settings.show().await)
}

async fn handle_patch_settings(
    State(state): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(val) = match body {
        Ok(b) => b,
        Err(err) => return api_error(StatusCode::UNPROCESSABLE_ENTITY, "invalid", &err.to_string(), None),
    };
    let Some(map) = val.as_object() else {
        return api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid",
            "settings patch must be a JSON object",
            None,
        );
    };
    for key in map.keys() {
        if !ALLOWED_SETTINGS_KEYS.contains(&key.as_str()) {
            return api_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid",
                &format!("unknown setting field {key:?}"),
                None,
            );
        }
    }
    let res = state
        .runtime
        .settings
        .patch(map, Some(principal.subject.as_str()))
        .await;
    if res.is_ok() {
        state.runtime.live.rebuild();
    }
    map_settings_result(res)
}

async fn handle_clear_settings(
    State(state): State<GatewayState>,
    Extension(principal): Extension<Principal>,
) -> Response {
    let res = state
        .runtime
        .settings
        .reset(Some(principal.subject.as_str()))
        .await;
    if res.is_ok() {
        state.runtime.live.rebuild();
    }
    map_settings_result(res)
}

async fn handle_list_tools(State(state): State<GatewayState>) -> Response {
    let specs = plugin_tool_specs(&state);
    map_settings_result(state.runtime.settings.tools(&specs).await)
}

async fn handle_switch_tool(
    State(state): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    Path(name): Path<String>,
    body: Result<Json<ToolSwitchBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    if !tool_name_re().is_match(&name) {
        return api_error(StatusCode::UNPROCESSABLE_ENTITY, "invalid", "invalid tool name", None);
    }
    let Json(switch) = match body {
        Ok(b) => b,
        Err(err) => return api_error(StatusCode::UNPROCESSABLE_ENTITY, "invalid", &err.to_string(), None),
    };
    let specs = plugin_tool_specs(&state);
    let res = state
        .runtime
        .settings
        .set_tool(&name, switch.enabled, &specs, Some(principal.subject.as_str()))
        .await;
    if res.is_ok() {
        state.runtime.live.rebuild();
    }
    map_settings_result(res)
}

// ============================================================================
// Admin Cases Endpoints
// ============================================================================

#[derive(Deserialize)]
struct CasesQuery {
    #[serde(default)]
    status: Option<String>,
    #[serde(default = "default_cases_limit")]
    limit: i64,
}

fn default_cases_limit() -> i64 {
    50
}

const VALID_CASE_STATUSES: &[&str] = &["open", "waiting", "needs_human", "done", "stopped"];

async fn handle_list_cases(
    State(state): State<GatewayState>,
    Query(q): Query<CasesQuery>,
) -> Response {
    if let Some(ref st) = q.status {
        if !VALID_CASE_STATUSES.contains(&st.as_str()) {
            return api_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid",
                &format!("unknown case status {st:?}"),
                None,
            );
        }
    }
    match state
        .runtime
        .cases
        .list_cases(q.status.as_deref(), q.limit.clamp(1, 200))
        .await
    {
        Ok(rows) => {
            let cases: Vec<Value> = rows.iter().map(case_to_json).collect();
            Json(json!({ "cases": cases })).into_response()
        }
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None),
    }
}

async fn handle_show_case(
    State(state): State<GatewayState>,
    Path(case_id): Path<i64>,
) -> Response {
    let record = match state.runtime.cases.get_case(case_id).await {
        Ok(Some(r)) => r,
        Ok(None) => return api_error(StatusCode::NOT_FOUND, "not_found", "no such case", None),
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None),
    };
    let events = match state.runtime.cases.list_events(case_id, 500).await {
        Ok(ev) => ev,
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None),
    };
    let mut obj = match case_to_json(&record) {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    obj.insert("events".into(), json!(events));
    Json(Value::Object(obj)).into_response()
}

async fn handle_wake_case(
    State(state): State<GatewayState>,
    Path(case_id): Path<i64>,
) -> Response {
    match state.runtime.cases.get_case(case_id).await {
        Ok(Some(_)) => {}
        Ok(None) => return api_error(StatusCode::NOT_FOUND, "not_found", "no such case", None),
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None),
    }
    match state.runtime.cases.wake_by_hand(case_id).await {
        Ok(true) => {
            let refreshed = state.runtime.cases.get_case(case_id).await.ok().flatten();
            let body = refreshed.as_ref().map(case_to_json).unwrap_or_else(|| json!({}));
            Json(body).into_response()
        }
        Ok(false) => api_error(
            StatusCode::CONFLICT,
            "not_live",
            "the case is closed, or its plugin is off",
            None,
        ),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None),
    }
}

async fn handle_try_case(
    State(state): State<GatewayState>,
    Path(case_id): Path<i64>,
) -> Response {
    match state.runtime.cases.get_case(case_id).await {
        Ok(Some(_)) => {}
        Ok(None) => return api_error(StatusCode::NOT_FOUND, "not_found", "no such case", None),
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None),
    }
    match state.runtime.cases.try_now(case_id).await {
        Ok(Some(outcome)) => Json(json!({ "sent": outcome.sent, "why": outcome.why })).into_response(),
        Ok(None) => api_error(
            StatusCode::CONFLICT,
            "not_live",
            "the case is closed, or its plugin is off",
            None,
        ),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None),
    }
}

// ============================================================================
// Admin Model & Model Entries Endpoints
// ============================================================================

const ALLOWED_MODEL_PATCH_KEYS: &[&str] = &[
    "provider",
    "model",
    "base_url",
    "reasoning",
    "dialect",
    "window_tokens",
    "api_key",
];

const ALLOWED_MODEL_ENTRY_KEYS: &[&str] = &[
    "label",
    "provider",
    "model",
    "base_url",
    "reasoning",
    "dialect",
    "window_tokens",
    "api_key",
];

const ALLOWED_MODEL_LIST_KEYS: &[&str] = &["provider", "base_url", "api_key", "entry_id"];

fn map_model_error(err: ModelAdminError) -> Response {
    match err {
        ModelAdminError::SecretKeyMissing => {
            api_error(StatusCode::CONFLICT, "no_encryption_key", &err.to_string(), None)
        }
        ModelAdminError::Entry { code, message } => {
            let status = match code {
                "not_found" => StatusCode::NOT_FOUND,
                "list_full" => StatusCode::CONFLICT,
                _ => StatusCode::BAD_REQUEST,
            };
            api_error(status, code, &message, None)
        }
        ModelAdminError::Invalid { message } => {
            api_error(StatusCode::UNPROCESSABLE_ENTITY, "invalid", &message, None)
        }
        ModelAdminError::Other(e) => {
            api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &e.to_string(), None)
        }
    }
}

fn validate_object_keys(val: &Value, allowed: &[&str]) -> Result<Map<String, Value>, Response> {
    let Some(map) = val.as_object() else {
        return Err(api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid",
            "request body must be a JSON object",
            None,
        ));
    };
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(api_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid",
                &format!("unknown field {key:?}"),
                None,
            ));
        }
    }
    Ok(map.clone())
}

fn check_entry_id(entry_id: &str) -> Result<(), Response> {
    if !entry_id_re().is_match(entry_id) {
        return Err(api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid",
            "entry_id must be 32 lowercase hex characters",
            None,
        ));
    }
    Ok(())
}

async fn handle_show_model(State(state): State<GatewayState>) -> Response {
    match state.runtime.model_admin.show().await {
        Ok(v) => Json(v).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None),
    }
}

async fn handle_patch_model(
    State(state): State<GatewayState>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(val) = match body {
        Ok(b) => b,
        Err(err) => return api_error(StatusCode::UNPROCESSABLE_ENTITY, "invalid", &err.to_string(), None),
    };
    let map = match validate_object_keys(&val, ALLOWED_MODEL_PATCH_KEYS) {
        Ok(m) => m,
        Err(resp) => return resp,
    };
    match state.runtime.model_admin.update(&map).await {
        Ok(v) => Json(v).into_response(),
        Err(err) => map_model_error(err),
    }
}

async fn handle_clear_model(State(state): State<GatewayState>) -> Response {
    match state.runtime.model_admin.clear().await {
        Ok(v) => Json(v).into_response(),
        Err(err) => map_model_error(err),
    }
}

async fn handle_list_provider_models(
    State(state): State<GatewayState>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(val) = match body {
        Ok(b) => b,
        Err(err) => return api_error(StatusCode::UNPROCESSABLE_ENTITY, "invalid", &err.to_string(), None),
    };
    let mut map = match validate_object_keys(&val, ALLOWED_MODEL_LIST_KEYS) {
        Ok(m) => m,
        Err(resp) => return resp,
    };
    let entry_id = match map.remove("entry_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            if let Err(resp) = check_entry_id(&s) {
                return resp;
            }
            Some(s)
        }
        Some(_) => {
            return api_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid",
                "entry_id must be a string or null",
                None,
            );
        }
    };
    match state
        .runtime
        .model_admin
        .list_provider_models(&map, entry_id.as_deref())
        .await
    {
        Ok(outcome) => {
            let status = if outcome.get("ok").and_then(Value::as_bool) == Some(true) {
                StatusCode::OK
            } else {
                StatusCode::BAD_GATEWAY
            };
            (status, Json(outcome)).into_response()
        }
        Err(err) => map_model_error(err),
    }
}

async fn handle_test_model(State(state): State<GatewayState>) -> Response {
    match state.runtime.model_admin.test().await {
        Ok(outcome) => {
            let status = if outcome.get("ok").and_then(Value::as_bool) == Some(true) {
                StatusCode::OK
            } else {
                StatusCode::BAD_GATEWAY
            };
            (status, Json(outcome)).into_response()
        }
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None),
    }
}

async fn handle_list_entries(State(state): State<GatewayState>) -> Response {
    match state.runtime.model_admin.entries().await {
        Ok(v) => Json(v).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &err.to_string(), None),
    }
}

async fn handle_add_entry(
    State(state): State<GatewayState>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(val) = match body {
        Ok(b) => b,
        Err(err) => return api_error(StatusCode::UNPROCESSABLE_ENTITY, "invalid", &err.to_string(), None),
    };
    let map = match validate_object_keys(&val, ALLOWED_MODEL_ENTRY_KEYS) {
        Ok(m) => m,
        Err(resp) => return resp,
    };
    match state.runtime.model_admin.add_entry(&map).await {
        Ok(v) => (StatusCode::CREATED, Json(v)).into_response(),
        Err(err) => map_model_error(err),
    }
}

async fn handle_patch_entry(
    State(state): State<GatewayState>,
    Path(entry_id): Path<String>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    if let Err(resp) = check_entry_id(&entry_id) {
        return resp;
    }
    let Json(val) = match body {
        Ok(b) => b,
        Err(err) => return api_error(StatusCode::UNPROCESSABLE_ENTITY, "invalid", &err.to_string(), None),
    };
    let map = match validate_object_keys(&val, ALLOWED_MODEL_ENTRY_KEYS) {
        Ok(m) => m,
        Err(resp) => return resp,
    };
    match state
        .runtime
        .model_admin
        .update_entry(&entry_id, &map)
        .await
    {
        Ok(v) => Json(v).into_response(),
        Err(err) => map_model_error(err),
    }
}

async fn handle_delete_entry(
    State(state): State<GatewayState>,
    Path(entry_id): Path<String>,
) -> Response {
    if let Err(resp) = check_entry_id(&entry_id) {
        return resp;
    }
    match state.runtime.model_admin.delete_entry(&entry_id).await {
        Ok(()) => Json(json!({ "deleted": entry_id })).into_response(),
        Err(err) => map_model_error(err),
    }
}

async fn handle_use_entry(
    State(state): State<GatewayState>,
    Path(entry_id): Path<String>,
) -> Response {
    if let Err(resp) = check_entry_id(&entry_id) {
        return resp;
    }
    match state.runtime.model_admin.use_entry(&entry_id).await {
        Ok(v) => Json(v).into_response(),
        Err(err) => map_model_error(err),
    }
}

async fn handle_test_entry(
    State(state): State<GatewayState>,
    Path(entry_id): Path<String>,
) -> Response {
    if let Err(resp) = check_entry_id(&entry_id) {
        return resp;
    }
    match state.runtime.model_admin.test_entry(&entry_id).await {
        Ok(outcome) => {
            let status = if outcome.get("ok").and_then(Value::as_bool) == Some(true) {
                StatusCode::OK
            } else {
                StatusCode::BAD_GATEWAY
            };
            (status, Json(outcome)).into_response()
        }
        Err(err) => map_model_error(err),
    }
}

// ============================================================================
// Admin Plugin Management Endpoints
// ============================================================================

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstallBody {
    source: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default, rename = "ref")]
    git_ref: Option<String>,
    #[serde(default)]
    enable: bool,
}

#[derive(Deserialize)]
struct ZipInstallQuery {
    #[serde(default)]
    enable: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PluginSettingsBody {
    #[serde(default)]
    settings: Map<String, Value>,
}

fn map_plugin_result(res: Result<Value, PluginError>) -> Response {
    match res {
        Ok(v) => Json(v).into_response(),
        Err(err) => match err.kind {
            PluginErrorKind::NotFound => {
                api_error(StatusCode::NOT_FOUND, "not_found", &err.to_string(), None)
            }
            PluginErrorKind::SecretKeyMissing => api_error(
                StatusCode::CONFLICT,
                "no_encryption_key",
                &err.to_string(),
                None,
            ),
            _ => api_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "plugin_error",
                &err.to_string(),
                None,
            ),
        },
    }
}

async fn handle_list_plugins(State(state): State<GatewayState>) -> Response {
    if let Err(err) = state.runtime.plugin_manager.refresh(false).await {
        warn!(error = %err, "plugin refresh failed before list");
    }
    map_plugin_result(state.runtime.plugin_manager.list().await)
}

async fn handle_show_plugin(
    State(state): State<GatewayState>,
    Path(name): Path<String>,
) -> Response {
    if let Err(err) = state.runtime.plugin_manager.refresh(false).await {
        warn!(plugin = %name, error = %err, "plugin refresh failed before show");
    }
    map_plugin_result(state.runtime.plugin_manager.show(&name).await)
}

async fn handle_install_plugin(
    State(state): State<GatewayState>,
    body: Result<Json<InstallBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(req) = match body {
        Ok(b) => b,
        Err(err) => return api_error(StatusCode::UNPROCESSABLE_ENTITY, "invalid", &err.to_string(), None),
    };
    match req.source.as_str() {
        "folder" => {
            let Some(path) = req.path.filter(|p| !p.is_empty() && p.chars().count() <= 1000) else {
                return api_error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "invalid",
                    "give the folder's path",
                    None,
                );
            };
            map_plugin_result(
                state
                    .runtime
                    .plugin_manager
                    .install_folder(PathBuf::from(path), req.enable)
                    .await,
            )
        }
        "git" => {
            let Some(url) = req.url.filter(|u| !u.is_empty() && u.chars().count() <= 500) else {
                return api_error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "invalid",
                    "give the repository's url",
                    None,
                );
            };
            if let Some(ref r) = req.git_ref {
                if r.is_empty() || r.chars().count() > 100 {
                    return api_error(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "invalid",
                        "ref must be 1 to 100 characters",
                        None,
                    );
                }
            }
            map_plugin_result(
                state
                    .runtime
                    .plugin_manager
                    .install_git(&url, req.git_ref.as_deref(), req.enable)
                    .await,
            )
        }
        other => api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid",
            &format!("unsupported install source {other:?} (use 'folder' or 'git')"),
            None,
        ),
    }
}

async fn handle_install_plugin_zip(
    State(state): State<GatewayState>,
    Query(q): Query<ZipInstallQuery>,
    body: axum::body::Bytes,
) -> Response {
    if body.len() > MAX_ZIP_BYTES {
        return api_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            &format!("the zip may have at most {MAX_ZIP_BYTES} bytes"),
            None,
        );
    }
    map_plugin_result(
        state
            .runtime
            .plugin_manager
            .install_zip(body.to_vec(), q.enable)
            .await,
    )
}

async fn handle_enable_plugin(
    State(state): State<GatewayState>,
    Path(name): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    let settings = if body.is_empty() {
        None
    } else {
        match serde_json::from_slice::<PluginSettingsBody>(&body) {
            Ok(parsed) => {
                if parsed.settings.len() > 100 {
                    return api_error(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "invalid",
                        "at most 100 settings",
                        None,
                    );
                }
                Some(parsed.settings)
            }
            Err(err) => {
                return api_error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "invalid",
                    &err.to_string(),
                    None,
                );
            }
        }
    };
    map_plugin_result(state.runtime.plugin_manager.enable(&name, settings).await)
}

async fn handle_disable_plugin(
    State(state): State<GatewayState>,
    Path(name): Path<String>,
) -> Response {
    map_plugin_result(state.runtime.plugin_manager.disable(&name).await)
}

async fn handle_configure_plugin(
    State(state): State<GatewayState>,
    Path(name): Path<String>,
    body: Result<Json<PluginSettingsBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(req) = match body {
        Ok(b) => b,
        Err(err) => return api_error(StatusCode::UNPROCESSABLE_ENTITY, "invalid", &err.to_string(), None),
    };
    if req.settings.len() > 100 {
        return api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid",
            "at most 100 settings",
            None,
        );
    }
    map_plugin_result(
        state
            .runtime
            .plugin_manager
            .configure(&name, req.settings)
            .await,
    )
}

async fn handle_uninstall_plugin(
    State(state): State<GatewayState>,
    Path(name): Path<String>,
) -> Response {
    let res = state
        .runtime
        .plugin_manager
        .uninstall(&name)
        .await
        .map(|()| json!({ "uninstalled": name }));
    map_plugin_result(res)
}

// ============================================================================
// Standard JSON Error Envelope
// ============================================================================

fn api_error(status: StatusCode, kind: &str, message: &str, ingress_id: Option<i64>) -> Response {
    let mut err = Map::new();
    err.insert("kind".into(), json!(kind));
    err.insert("message".into(), json!(message));
    if let Some(id) = ingress_id {
        err.insert("ingress_id".into(), json!(id));
    }
    (status, Json(json!({ "error": err }))).into_response()
}
