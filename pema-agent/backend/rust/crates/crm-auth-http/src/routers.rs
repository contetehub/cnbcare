//! Axum routers for system health, staff auth/JWKS, admin staff management, and live SSE.
//!
//! Matches 100% of paths, HTTP status codes, headers, and wire DTOs in `backend/openapi.json`
//! and `pema/api/routers/{system,auth,admin_users,live}.py`.

use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::Deserialize;
use uuid::Uuid;

use crm_contracts::auth::{
    AgentTokenResponse, AuthenticatedUser, ChangePasswordRequest, JwksResponse, LoginRequest,
    MeResponse, PermissionsResponse, PublicJwk, ResetPasswordRequest, StaffUserCreate,
    StaffUserOut, StaffUserUpdate,
};
use crm_contracts::{
    has_permission, is_doctor_scoped, permissions_for, require, to_vn, ActionContext, ActorType,
    DomainError, DomainResult, ErrorCode, HealthResponse, Page, Permission, Role,
};
use crm_crypto::{mint_agent_token, AgentTokenSubject};
use crm_live::{
    build_live_sse_response, StreamAccess, BUS_WAIT_TIMEOUT, TOO_MANY_MESSAGE, UNAVAILABLE_MESSAGE,
};

use crate::auth_service;
use crate::extractors::{
    build_clear_cookie_header, build_set_cookie_header, extract_cookie, AppJson, AppPath,
    AppQuery, AuthCtx, ClientIp, CurrentUser, RequestId,
};
use crate::state::CrmHttpState;

const CHANGE_PASSWORD_RATE_LIMITED_MESSAGE: &str =
    "Thử đổi mật khẩu quá nhiều lần. Vui lòng đợi một phút.";
const ADMIN_AGENTS_FORBIDDEN_MESSAGE: &str = "Bạn không có quyền quản trị agent.";
const CREATE_USER_RATE_LIMITED_MESSAGE: &str =
    "Tạo tài khoản quá nhiều lần. Vui lòng đợi một phút.";
const RESET_PASSWORD_RATE_LIMITED_MESSAGE: &str =
    "Đặt lại mật khẩu quá nhiều lần. Vui lòng đợi một phút.";

/// Query parameters for `GET /api/v1/admin/users`.
#[derive(Debug, Deserialize)]
pub struct ListUsersQuery {
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub role: Option<Role>,
    #[serde(default)]
    pub active: Option<bool>,
    #[serde(default = "default_page_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

fn default_page_limit() -> i64 {
    50
}

/// Compute SSE [`StreamAccess`] for an authenticated staff user (1:1 `pema/api/live_access.py`).
///
/// Doctors receive no entity IDs (`with_ids = false`) because they are scoped to their own
/// patients only.
pub fn stream_access_of(user: &AuthenticatedUser) -> StreamAccess {
    let ctx = user.action_context(None, None);
    StreamAccess::from_permissions(
        has_permission(&ctx, Permission::CrmTaskRead),
        has_permission(&ctx, Permission::AppointmentRead),
        is_doctor_scoped(&ctx),
    )
}

/// Root-mounted system router: `GET /healthz`.
pub fn system_router() -> Router<CrmHttpState> {
    Router::new().route("/healthz", get(healthz))
}

/// Auth & JWKS router (mounted under `/api/v1`).
pub fn auth_router() -> Router<CrmHttpState> {
    Router::new()
        .route("/auth/login", post(login_handler))
        .route("/auth/refresh", post(refresh_handler))
        .route("/auth/logout", post(logout_handler))
        .route("/auth/password", post(change_password_handler))
        .route("/me", get(me_handler))
        .route("/permissions", get(permissions_handler))
        .route("/auth/agent-token", post(agent_token_handler))
        .route("/.well-known/jwks.json", get(jwks_handler))
}

/// Admin staff account management router (mounted under `/api/v1`).
pub fn admin_users_router() -> Router<CrmHttpState> {
    Router::new()
        .route("/admin/users", get(list_users_handler).post(create_user_handler))
        .route("/admin/users/:user_id", patch(update_user_handler))
        .route(
            "/admin/users/:user_id/password",
            post(reset_user_password_handler),
        )
}

/// Live SSE router (mounted under `/api/v1`): `GET /events`.
pub fn live_router() -> Router<CrmHttpState> {
    Router::new().route("/events", get(stream_events_handler))
}

// ===== System handlers =====

async fn healthz() -> Json<HealthResponse> {
    Json(HealthResponse::ok(env!("CARGO_PKG_VERSION")))
}

// ===== Auth handlers =====

fn ordered_permissions(role: Role) -> Vec<Permission> {
    let mut perms: Vec<Permission> = permissions_for(ActorType::User, Some(role)).to_vec();
    perms.sort_by_key(|p| p.as_str());
    perms
}

async fn login_handler(
    State(state): State<CrmHttpState>,
    ClientIp(ip): ClientIp,
    RequestId(req_id): RequestId,
    AppJson(body): AppJson<LoginRequest>,
) -> DomainResult<Response> {
    let result = auth_service::login(&state, body, &ip, req_id.clone())
        .await
        .map_err(|err| err.with_request_id(req_id.clone()))?;

    let cookie = build_set_cookie_header(
        &state.settings.session_cookie_name,
        &result.token,
        result.max_age_seconds,
        state.settings.cookie_secure(),
    )
    .map_err(|err| err.with_request_id(req_id))?;

    let mut response = Json(result.user.session_info()).into_response();
    response.headers_mut().insert(header::SET_COOKIE, cookie);
    Ok(response)
}

async fn refresh_handler(
    State(state): State<CrmHttpState>,
    CurrentUser(user): CurrentUser,
    RequestId(req_id): RequestId,
) -> DomainResult<Response> {
    let result = auth_service::refresh(&state, &user, req_id.clone())
        .await
        .map_err(|err| err.with_request_id(req_id.clone()))?;

    let cookie = build_set_cookie_header(
        &state.settings.session_cookie_name,
        &result.token,
        result.max_age_seconds,
        state.settings.cookie_secure(),
    )
    .map_err(|err| err.with_request_id(req_id))?;

    let mut response = Json(result.user.session_info()).into_response();
    response.headers_mut().insert(header::SET_COOKIE, cookie);
    Ok(response)
}

async fn logout_handler(
    State(state): State<CrmHttpState>,
    CurrentUser(user): CurrentUser,
    RequestId(req_id): RequestId,
) -> DomainResult<Response> {
    auth_service::revoke_session(&state, &user, req_id.clone())
        .await
        .map_err(|err| err.with_request_id(req_id.clone()))?;

    let clear_cookie = build_clear_cookie_header(
        &state.settings.session_cookie_name,
        state.settings.cookie_secure(),
    )
    .map_err(|err| err.with_request_id(req_id))?;

    let mut response = StatusCode::NO_CONTENT.into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, clear_cookie);
    Ok(response)
}

async fn change_password_handler(
    State(state): State<CrmHttpState>,
    CurrentUser(user): CurrentUser,
    RequestId(req_id): RequestId,
    AppJson(body): AppJson<ChangePasswordRequest>,
) -> DomainResult<StatusCode> {
    let bucket = format!("password:{}", user.user_id);
    if !state.login_rate_limiter.allow(&bucket) {
        return Err(
            DomainError::new(ErrorCode::RateLimited, CHANGE_PASSWORD_RATE_LIMITED_MESSAGE)
                .with_request_id(req_id),
        );
    }

    let ctx = user.action_context(req_id.clone(), None);
    auth_service::change_password(
        &state,
        &ctx,
        &body.current_password,
        &body.new_password,
        Some(user.session_id),
    )
    .await
    .map_err(|err| err.with_request_id(req_id))?;

    state.login_rate_limiter.clear(&bucket);
    Ok(StatusCode::NO_CONTENT)
}

async fn me_handler(CurrentUser(user): CurrentUser) -> Json<MeResponse> {
    let permissions = ordered_permissions(user.role);
    Json(MeResponse {
        user: user.summary(),
        permissions,
    })
}

async fn permissions_handler(CurrentUser(user): CurrentUser) -> Json<PermissionsResponse> {
    let permissions = ordered_permissions(user.role);
    Json(PermissionsResponse {
        role: user.role,
        permissions,
    })
}

async fn agent_token_handler(
    State(state): State<CrmHttpState>,
    CurrentUser(user): CurrentUser,
    RequestId(req_id): RequestId,
) -> DomainResult<Response> {
    let held = permissions_for(ActorType::User, Some(user.role));
    if !held.contains(&Permission::AdminAgents) {
        return Err(
            DomainError::forbidden(ADMIN_AGENTS_FORBIDDEN_MESSAGE).with_request_id(req_id),
        );
    }

    let subject = AgentTokenSubject {
        user_id: user.user_id,
        display_name: user.display_name,
        role: user.role.as_str().to_string(),
        session_expires_at: user.expires_at.with_timezone(&Utc),
    };
    let (token, expires_at) = mint_agent_token(&state.signing_key, &subject, Utc::now())
        .map_err(|_| {
            DomainError::internal("Không thể tạo token quản trị agent.").with_request_id(req_id)
        })?;

    let mut response = Json(AgentTokenResponse {
        token,
        expires_at: to_vn(expires_at),
    })
    .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

async fn jwks_handler(State(state): State<CrmHttpState>) -> Response {
    let raw = state.signing_key.public_jwk();
    let jwk = PublicJwk {
        kty: raw.kty,
        crv: raw.crv,
        x: raw.x,
        kid: raw.kid,
        use_: raw.key_use,
        alg: raw.alg,
    };
    let mut response = Json(JwksResponse { keys: vec![jwk] }).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=300"),
    );
    response
}

// ===== Admin users handlers =====

fn spend_admin_users_budget(
    state: &CrmHttpState,
    ctx: &ActionContext,
    bucket: &str,
    message: &str,
) -> DomainResult<()> {
    // Check permission first so unauthorized callers receive 403 and never spend the owner's budget.
    require(ctx, Permission::AdminUsers)?;
    let actor_key = ctx
        .actor_user_id
        .map(|id| id.to_string())
        .unwrap_or_default();
    if !state
        .login_rate_limiter
        .allow(&format!("{bucket}:{actor_key}"))
    {
        return Err(DomainError::new(ErrorCode::RateLimited, message));
    }
    Ok(())
}

async fn list_users_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppQuery(query): AppQuery<ListUsersQuery>,
) -> DomainResult<Json<Page<StaffUserOut>>> {
    let page = auth_service::list_staff(
        &state,
        &ctx,
        query.q.as_deref(),
        query.role,
        query.active,
        query.limit,
        query.offset,
    )
    .await
    .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(page))
}

async fn create_user_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(body): AppJson<StaffUserCreate>,
) -> DomainResult<(StatusCode, Json<StaffUserOut>)> {
    spend_admin_users_budget(&state, &ctx, "create-user", CREATE_USER_RATE_LIMITED_MESSAGE)
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;

    let created = auth_service::create_staff(&state, &ctx, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn update_user_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(user_id): AppPath<Uuid>,
    AppJson(body): AppJson<StaffUserUpdate>,
) -> DomainResult<Json<StaffUserOut>> {
    let updated = auth_service::update_staff(&state, &ctx, user_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(updated))
}

async fn reset_user_password_handler(
    State(state): State<CrmHttpState>,
    CurrentUser(user): CurrentUser,
    RequestId(req_id): RequestId,
    AppPath(user_id): AppPath<Uuid>,
    AppJson(body): AppJson<ResetPasswordRequest>,
) -> DomainResult<StatusCode> {
    let ctx = user.action_context(req_id.clone(), None);
    spend_admin_users_budget(
        &state,
        &ctx,
        "reset-password",
        RESET_PASSWORD_RATE_LIMITED_MESSAGE,
    )
    .map_err(|err| err.with_request_id(req_id.clone()))?;

    auth_service::set_password(&state, &ctx, user_id, &body.new_password)
        .await
        .map_err(|err| err.with_request_id(req_id))?;
    Ok(StatusCode::NO_CONTENT)
}

// ===== Live SSE handler =====

async fn stream_events_handler(
    State(state): State<CrmHttpState>,
    CurrentUser(user): CurrentUser,
    RequestId(req_id): RequestId,
    headers: HeaderMap,
) -> DomainResult<Response> {
    if !state.live.hub.wait_available(BUS_WAIT_TIMEOUT).await {
        return Err(
            DomainError::new(ErrorCode::ChannelUnavailable, UNAVAILABLE_MESSAGE)
                .with_request_id(req_id),
        );
    }

    let sub = state.live.hub.subscribe(user.user_id).map_err(|_| {
        DomainError::new(ErrorCode::RateLimited, TOO_MANY_MESSAGE).with_request_id(req_id)
    })?;

    let token = extract_cookie(&headers, &state.settings.session_cookie_name);
    let initial_access = stream_access_of(&user);

    let refresh_state = state.clone();
    let refresh_access = move || {
        let st = refresh_state.clone();
        let tok = token.clone();
        async move {
            match auth_service::verify_session_token(&st, tok.as_deref()).await {
                Ok(Some(fresh)) => Some(stream_access_of(&fresh)),
                _ => None, // fail closed: client reconnects and re-authenticates from scratch
            }
        }
    };

    Ok(build_live_sse_response(sub, initial_access, refresh_access))
}
