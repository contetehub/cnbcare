//! Axum router composition root for the Pema CRM API.
//!
//! Mirrors `pema/bootstrap.py` and `pema/api/router.py`:
//! - Root merges `crm_auth_http::system_router()` (`/healthz`).
//! - `/api/v1` nests auth, admin-users, live SSE, and all CRM feature routers.
//! - Applies `staff_session_middleware` (default-deny staff session + L2 404 gate for
//!   `/api/v1/agent-gateway/*` when `PEMA_AGENT_GATEWAY_PUBLIC_KEYS` is empty) and outermost
//!   `body_limit_middleware` (4 MiB ceiling, exempting clinical media binary uploads).

use axum::middleware::{from_fn, from_fn_with_state};
use axum::Router;

use crm_auth_http::{
    admin_users_router, auth_router, body_limit_middleware, live_router, staff_session_middleware,
    system_router, CrmHttpState,
};

/// Build the full CRM HTTP application router with middleware layers in exact precedence order.
pub fn build_router(state: CrmHttpState) -> Router {
    let api_router = Router::new()
        .merge(auth_router())
        .merge(admin_users_router())
        .merge(live_router())
        .merge(crm_feat_patients::router())
        .merge(crm_feat_care::router())
        .merge(crm_feat_profile_resources::router())
        .merge(crm_feat_appointments::router())
        .merge(crm_feat_agent_gateway::router())
        .merge(crm_feat_orders::router())
        .merge(crm_feat_cskh::router())
        .merge(crm_feat_finance::router())
        .merge(crm_feat_hub_ghtk::router())
        .merge(crm_feat_hub_ghtk::internal_write_router())
        .merge(crm_feat_hub_misa::router())
        .merge(crm_feat_hub_misa::internal_router())
        .merge(crm_feat_hub_rx::router())
        .merge(crm_feat_hub_rx::internal_router())
        .merge(crm_feat_hub_social::router());

    Router::new()
        .merge(system_router())
        .nest("/api/v1", api_router)
        // Applied inner to `body_limit_middleware`: enforces default-deny staff sessions,
        // admin RBAC/audit, and L2 404 on `/api/v1/agent-gateway/*` when keys are unset.
        .layer(from_fn_with_state(state.clone(), staff_session_middleware))
        // Added LAST = outermost: applies the 4 MiB body ceiling before any middleware or
        // handler reads the request body (matches `pema/bootstrap.py`).
        .layer(from_fn(body_limit_middleware))
        .with_state(state)
}
