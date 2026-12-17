//! HTTP auth, session middleware, extractors, agent-gateway auth (L2), and core CRM routers.
//!
//! 1:1 Rust port of `pema/api/{request_id,client_ip,body_limit,read_rate_limit,errors,
//! dashboard_auth,dashboard_password_store,dashboard_session_store,dashboard_staff_store,
//! agent_gateway_auth,live_access}.py`, `pema/composition/auth_bridge.py`, and
//! `pema/api/routers/{system,auth,admin_users,live}.py`.

pub mod agent_gateway_auth;
pub mod auth_service;
pub mod body_limit;
pub mod client_ip;
pub mod extractors;
pub mod middleware;
pub mod read_rate_limit;
pub mod request_id;
pub mod routers;
pub mod state;

pub use agent_gateway_auth::{
    agent_gateway_gate_middleware, count_person_write, extract_bearer_token,
    parse_gateway_subject, verify_agent_gateway_request, AgentAppointmentChangeCtx,
    AgentAppointmentReadCtx, AgentBookingCtx, AgentContactCtx, AgentGatewayPrincipal,
    AgentRemindersCtx, AgentSlotsCtx,
};
pub use auth_service::{
    change_password, create_staff, list_staff, login, record_audit, refresh, revoke_session,
    set_password, update_staff, verify_session_token, LoginResult, FORBIDDEN_AUDIT_DETAIL_KEYS,
};
pub use body_limit::{body_limit_middleware, enforce_body_limit, is_exempt, MAX_BODY_BYTES};
pub use client_ip::{
    parse_trusted_proxies, peer_ip_from_extensions, resolve_client_ip, rightmost_forwarded_for,
    TrustedProxyError,
};
pub use extractors::{
    build_clear_cookie_header, build_set_cookie_header, extract_cookie, AppJson, AppPath,
    AppQuery, AuthCtx, ClientIp, CurrentUser, RequestId,
};
pub use middleware::{
    admin_family, router_permission, staff_session_middleware, ADMIN_PREFIX, AGENT_GATEWAY_PREFIX,
    API_PREFIX, AUDITED_FAMILIES, PUBLIC_API_PREFIXES,
};
pub use read_rate_limit::{
    FixedWindowLimiter, GatewayWriteLimiter, LoginRateLimiter, ReadRateLimiter,
    GATEWAY_ALL_PER_MINUTE, GATEWAY_WRITES_PER_HOUR, GATEWAY_WRITE_WINDOW_MS, LOGIN_MAX_ATTEMPTS,
    PRUNE_THRESHOLD, SEEN_JTI_PRUNE_AT, STAFF_LIST_MAX_PER_MINUTE, WINDOW_MS,
};
pub use request_id::{
    clean_request_id, idempotency_key_from_headers, request_id_from_headers,
    MAX_IDEMPOTENCY_KEY_LEN, MAX_REQUEST_ID_LEN,
};
pub use routers::{
    admin_users_router, auth_router, live_router, stream_access_of, system_router, ListUsersQuery,
};
pub use state::{action_context_from_headers, CrmHttpState, StateInitError};
