//! Authentication and rate-limiting for `/api/v1/agent-gateway/*` (Boundary Invariant L2).
//!
//! 1:1 Rust port of `pema/api/agent_gateway_auth.py` enforcing `.claude/rules/agent-crm-boundary.md`:
//! - When `state.gateway_public_keys.is_empty()` (`PEMA_AGENT_GATEWAY_PUBLIC_KEYS` unset/empty),
//!   EVERY request to `/api/v1/agent-gateway/*` immediately returns `404 Not Found`.
//! - When enabled, accepts only short-lived Ed25519 (`EdDSA`) Bearer JWTs issued by
//!   `pema-crm-signer` with `aud = pema-agent-gateway`, `exp - iat <= 120s`, unique non-replayed
//!   `jti`, and **exactly one `agent.*` permission** in `scope` matching the route's permission.
//! - Rejects `aud = pema-agent` and any staff cookie.
//! - Enforces 300 calls/min globally across the gateway and 10 writes/hour per `(channel, external_id)`.

use async_trait::async_trait;
use axum::extract::{FromRef, FromRequestParts, Request, State};
use axum::http::header::{self, HeaderMap};
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use serde_json::json;

use crm_contracts::{
    ActionContext, ActionSource, ActorType, DomainError, DomainResult, ErrorCode, JsonObject,
    Permission,
};
use crm_crypto::agent_token::GATEWAY_LEEWAY_SECS;
use crm_crypto::verify_agent_gateway_jwt;

use crate::request_id::{idempotency_key_from_headers, request_id_from_headers};
use crate::state::CrmHttpState;

pub const GATEWAY_NOT_FOUND_MESSAGE: &str = "Không tìm thấy.";
pub const GATEWAY_UNAUTHENTICATED_MESSAGE: &str = "Token của agent không hợp lệ.";
pub const GATEWAY_FORBIDDEN_MESSAGE: &str = "Token của agent không có quyền này.";
pub const GATEWAY_RATE_LIMITED_MESSAGE: &str = "Agent gọi quá nhiều; thử lại sau ít phút.";

/// Verified agent-gateway caller extracted from a single-scope Ed25519 Bearer JWT.
#[derive(Debug, Clone)]
pub struct AgentGatewayPrincipal {
    pub ctx: ActionContext,
    pub permission: Permission,
    pub jti: String,
    /// Optional `(channel, external_id)` parsed from the JWT `sub` claim (e.g. `"zalo:12345"`).
    pub subject: Option<(String, String)>,
}

/// Extract `(channel, external_id)` from the optional `sub` claim (`"channel:external_id"` or
/// `"channel/external_id"`).
pub fn parse_gateway_subject(sub: Option<&str>) -> Option<(String, String)> {
    let raw = sub?.trim();
    if raw.is_empty() {
        return None;
    }
    let (channel, external_id) = raw
        .split_once(':')
        .or_else(|| raw.split_once('/'))?;
    if channel.is_empty() || external_id.is_empty() {
        return None;
    }
    Some((channel.to_string(), external_id.to_string()))
}

/// Extract the raw token from an `Authorization: Bearer <token>` header.
pub fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, token) = raw.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed)
}

/// Verify an inbound `/api/v1/agent-gateway/*` request for a single required `agent.*` permission.
///
/// L2 guarantees:
/// 1. Returns `404 Not Found` immediately if `state.gateway_public_keys.is_empty()`.
/// 2. Verifies EdDSA signature, `iss = pema-crm-signer`, `aud = pema-agent-gateway`, `exp`,
///    `iat`, `exp - iat <= 120s`, and non-replayed `jti`.
/// 3. Requires `scope` to hold **strictly 1 permission**, and that permission MUST be an
///    `agent.*` permission equal to `required`.
/// 4. Enforces the global 300 calls/min gateway rate limit.
pub fn verify_agent_gateway_request(
    state: &CrmHttpState,
    headers: &HeaderMap,
    required: Permission,
) -> DomainResult<AgentGatewayPrincipal> {
    let req_id = request_id_from_headers(headers);

    // L2: gateway is closed with 404 whenever PEMA_AGENT_GATEWAY_PUBLIC_KEYS is unset/empty.
    if state.gateway_public_keys.is_empty() {
        return Err(DomainError::not_found(GATEWAY_NOT_FOUND_MESSAGE).with_request_id(req_id));
    }

    let Some(token) = extract_bearer_token(headers) else {
        return Err(
            DomainError::unauthenticated(GATEWAY_UNAUTHENTICATED_MESSAGE).with_request_id(req_id),
        );
    };

    let now_utc = Utc::now();
    let claims = verify_agent_gateway_jwt(token, &state.gateway_public_keys, now_utc).map_err(
        |_| DomainError::unauthenticated(GATEWAY_UNAUTHENTICATED_MESSAGE).with_request_id(req_id.clone()),
    )?;

    if !state.gateway_write_limiter.record_jti_first_use(
        &claims.jti,
        claims.exp,
        now_utc.timestamp(),
        GATEWAY_LEEWAY_SECS,
    ) {
        return Err(
            DomainError::unauthenticated(GATEWAY_UNAUTHENTICATED_MESSAGE).with_request_id(req_id),
        );
    }

    // L2: every gateway token carries strictly ONE `agent.*` permission matching this route.
    let scopes: Vec<&str> = claims
        .scope
        .as_deref()
        .unwrap_or("")
        .split_whitespace()
        .collect();
    if !required.is_agent_gateway() || scopes.len() != 1 || scopes[0] != required.as_str() {
        let mut details = JsonObject::new();
        details.insert("permission".to_string(), json!(required.as_str()));
        return Err(DomainError::with_details(
            ErrorCode::Forbidden,
            GATEWAY_FORBIDDEN_MESSAGE,
            details,
        )
        .with_request_id(req_id));
    }

    if !state.gateway_write_limiter.allow_gateway_call() {
        return Err(
            DomainError::new(ErrorCode::RateLimited, GATEWAY_RATE_LIMITED_MESSAGE)
                .with_request_id(req_id),
        );
    }

    let subject = parse_gateway_subject(claims.sub.as_deref());
    let ctx = ActionContext {
        clinic_id: state.clinic_id,
        actor_type: ActorType::Agent,
        actor_user_id: None,
        actor_role: None,
        source: ActionSource::Agent,
        request_id: req_id,
        idempotency_key: idempotency_key_from_headers(headers),
    };

    Ok(AgentGatewayPrincipal {
        ctx,
        permission: required,
        jti: claims.jti,
        subject,
    })
}

/// Count one write against the hourly per-person `(channel, external_id)` budget (10/hr).
pub fn count_person_write(
    state: &CrmHttpState,
    channel: &str,
    external_id: &str,
) -> DomainResult<()> {
    state
        .gateway_write_limiter
        .count_person_write(channel, external_id)
}

/// Axum middleware that returns `404 Not Found` immediately for any `/api/v1/agent-gateway/*`
/// request when `PEMA_AGENT_GATEWAY_PUBLIC_KEYS` is not configured (L2).
pub async fn agent_gateway_gate_middleware(
    State(state): State<CrmHttpState>,
    request: Request,
    next: Next,
) -> Response {
    if state.gateway_public_keys.is_empty() {
        let req_id = request_id_from_headers(request.headers());
        return DomainError::not_found(GATEWAY_NOT_FOUND_MESSAGE)
            .with_request_id(req_id)
            .into_response();
    }
    next.run(request).await
}

macro_rules! define_gateway_extractor {
    ($name:ident, $perm:expr, $doc:literal) => {
        #[doc = $doc]
        #[derive(Debug, Clone)]
        pub struct $name(pub AgentGatewayPrincipal);

        #[async_trait]
        impl<S> FromRequestParts<S> for $name
        where
            S: Send + Sync,
            CrmHttpState: FromRef<S>,
        {
            type Rejection = DomainError;

            async fn from_request_parts(
                parts: &mut Parts,
                state: &S,
            ) -> Result<Self, Self::Rejection> {
                let crm = CrmHttpState::from_ref(state);
                let principal = verify_agent_gateway_request(&crm, &parts.headers, $perm)?;
                Ok(Self(principal))
            }
        }
    };
}

define_gateway_extractor!(
    AgentSlotsCtx,
    Permission::AgentSlotsRead,
    "Agent gateway extractor requiring strictly `agent.slots.read`."
);
define_gateway_extractor!(
    AgentContactCtx,
    Permission::AgentContactWrite,
    "Agent gateway extractor requiring strictly `agent.contact.write`."
);
define_gateway_extractor!(
    AgentBookingCtx,
    Permission::AgentBookingWrite,
    "Agent gateway extractor requiring strictly `agent.booking.write`."
);
define_gateway_extractor!(
    AgentAppointmentReadCtx,
    Permission::AgentAppointmentRead,
    "Agent gateway extractor requiring strictly `agent.appointment.read`."
);
define_gateway_extractor!(
    AgentAppointmentChangeCtx,
    Permission::AgentAppointmentChange,
    "Agent gateway extractor requiring strictly `agent.appointment.change`."
);
define_gateway_extractor!(
    AgentRemindersCtx,
    Permission::AgentRemindersRead,
    "Agent gateway extractor requiring strictly `agent.reminders.read`."
);
