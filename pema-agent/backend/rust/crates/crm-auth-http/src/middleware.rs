//! Default-deny staff session middleware and admin-route permission / audit guard.
//!
//! 1:1 Rust port of `pema/composition/auth_bridge.py` (SEC-13, SEC-23) plus L2 defense-in-depth:
//! - Every `/api/v1/*` route except `PUBLIC_API_PREFIXES` refuses requests without a session
//!   cookie with HTTP 401 `"Bạn chưa đăng nhập."`.
//! - When `state.gateway_public_keys.is_empty()`, `/api/v1/agent-gateway/*` immediately returns
//!   HTTP 404 `"Không tìm thấy."` (L2).
//! - `/api/v1/hub/webhooks/ghtk/*` and `/api/v1/hub-internal/*` have no staff session: their handlers
//!   check the webhook secret in the path and the HMAC signature themselves.
//! - For `/api/v1/admin/<family>/*`: verifies the session cookie up front, inserts
//!   [`crm_contracts::auth::AuthenticatedUser`] into request extensions (so [`crate::extractors::CurrentUser`]
//!   reuses it without a second DB query), enforces [`router_permission`] for families without
//!   their own service-level permission checks, and writes a `clinic.audit_log` row for
//!   successful mutations (`POST`/`PUT`/`PATCH`/`DELETE`, status `< 400`) under `AUDITED_FAMILIES`.

use axum::extract::{Request, State};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crm_contracts::{
    permissions_for, ActorType, DomainError, JsonObject, Permission, FORBIDDEN_MESSAGE,
};

use crate::auth_service;
use crate::extractors::extract_cookie;
use crate::request_id::request_id_from_headers;
use crate::state::CrmHttpState;

/// API path prefix guarded by default-deny session enforcement.
pub const API_PREFIX: &str = "/api/v1/";

/// Admin API path prefix where session, RBAC family permissions, and fallback audits run.
pub const ADMIN_PREFIX: &str = "/api/v1/admin/";

/// Agent gateway path prefix (authenticated via Ed25519 JWT, 404 when disabled per L2).
pub const AGENT_GATEWAY_PREFIX: &str = "/api/v1/agent-gateway";

/// Routes under `/api/v1/` that authenticate without a staff session cookie.
///
/// - `hub/webhooks/ghtk/`: called by GHTK; the handler checks the secret carried by the URL.
/// - `hub-internal/`: called by the hub connectors; the handler checks the HMAC signature
///   (`settings.hub_internal_key`, 404 while it is unset).
pub const PUBLIC_API_PREFIXES: &[&str] = &[
    "/api/v1/auth/login",
    "/api/v1/.well-known/",
    "/api/v1/agent-gateway/",
    "/api/v1/hub/webhooks/ghtk/",
    "/api/v1/hub-internal/",
];

/// Admin families whose services do not write their own `clinic.audit_log` row (SEC-23).
pub const AUDITED_FAMILIES: &[&str] = &["kb", "mcp", "schedules", "tools"];

/// Vietnamese unauthenticated error message returned by the session guard.
pub const UNAUTHENTICATED_GUARD_MESSAGE: &str = "Bạn chưa đăng nhập.";

/// Permission enforced by middleware for admin router families that lack a service-level check.
pub fn router_permission(family: &str) -> Option<Permission> {
    match family {
        "model" => Some(Permission::AdminModel),
        "usage" | "traces" => Some(Permission::AdminUsage),
        "logs" => Some(Permission::AdminLogs),
        "tools" => Some(Permission::AdminTools),
        "schedules" => Some(Permission::AdminSchedules),
        "mcp" => Some(Permission::AdminMcp),
        "policy" => Some(Permission::AdminPolicy),
        _ => None,
    }
}

/// Extract the `<family>` segment from `/api/v1/admin/<family>/...`.
pub fn admin_family(path: &str) -> Option<&str> {
    let rest = path.strip_prefix(ADMIN_PREFIX)?;
    let segment = rest.split('/').next()?;
    if segment.is_empty() {
        None
    } else {
        Some(segment)
    }
}

fn is_unsafe_method(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    )
}

fn is_agent_gateway_path(path: &str) -> bool {
    path == AGENT_GATEWAY_PREFIX || path.starts_with("/api/v1/agent-gateway/")
}

fn is_public_api_path(path: &str) -> bool {
    PUBLIC_API_PREFIXES.iter().any(|prefix| path.starts_with(prefix))
}

/// Axum middleware enforcing default-deny staff authentication, admin RBAC, and SEC-23 auditing.
pub async fn staff_session_middleware(
    State(state): State<CrmHttpState>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path().to_string();

    if !path.starts_with(API_PREFIX) {
        return next.run(request).await;
    }

    let req_id = request_id_from_headers(request.headers());

    // L2 invariant: `/api/v1/agent-gateway/*` returns 404 immediately when no public keys are set.
    if is_agent_gateway_path(&path) {
        if state.gateway_public_keys.is_empty() {
            return DomainError::not_found("Không tìm thấy.")
                .with_request_id(req_id)
                .into_response();
        }
        return next.run(request).await;
    }

    if is_public_api_path(&path) {
        return next.run(request).await;
    }

    let token = extract_cookie(request.headers(), &state.settings.session_cookie_name);
    let family = admin_family(&path).map(ToOwned::to_owned);

    let Some(fam) = family else {
        // Non-admin staff route under /api/v1/*: default-deny when cookie is absent.
        // Downstream `CurrentUser` / `AuthCtx` performs the single DB session verification.
        if token.is_none() {
            return DomainError::unauthenticated(UNAUTHENTICATED_GUARD_MESSAGE)
                .with_request_id(req_id)
                .into_response();
        }
        return next.run(request).await;
    };

    // Admin route: verify the session cookie once here and cache `AuthenticatedUser` in extensions.
    let user = match token.as_deref() {
        Some(raw) => match auth_service::verify_session_token(&state, Some(raw)).await {
            Ok(Some(authed)) => authed,
            Ok(None) => {
                return DomainError::unauthenticated(UNAUTHENTICATED_GUARD_MESSAGE)
                    .with_request_id(req_id)
                    .into_response();
            }
            Err(err) => return err.with_request_id(req_id).into_response(),
        },
        None => {
            return DomainError::unauthenticated(UNAUTHENTICATED_GUARD_MESSAGE)
                .with_request_id(req_id)
                .into_response();
        }
    };

    if let Some(required) = router_permission(&fam) {
        let held = permissions_for(ActorType::User, Some(user.role));
        if !held.contains(&required) {
            return DomainError::forbidden(FORBIDDEN_MESSAGE)
                .with_request_id(req_id)
                .into_response();
        }
    }

    request.extensions_mut().insert(user.clone());

    let method = request.method().clone();
    let response = next.run(request).await;

    if AUDITED_FAMILIES.contains(&fam.as_str())
        && is_unsafe_method(&method)
        && response.status().as_u16() < 400
    {
        let ctx = user.action_context(req_id, None);
        let action = format!("admin.{fam}.{}", method.as_str().to_ascii_lowercase());
        let entity_id: String = path.chars().take(200).collect();
        let mut details = JsonObject::new();
        details.insert("status".to_string(), json!(response.status().as_u16()));

        if let Err(err) = auth_service::record_audit(
            &state.pool,
            &ctx,
            &action,
            "admin_route",
            Some(entity_id.as_str()),
            Some(details),
        )
        .await
        {
            tracing::error!(
                family = %fam,
                error = %err,
                "audit of an admin change failed"
            );
        }
    }

    response
}
