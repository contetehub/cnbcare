//! Shared Axum application state (`CrmHttpState`) for all CRM HTTP routers.

use std::sync::Arc;

use axum::http::HeaderMap;
use ed25519_dalek::VerifyingKey;
use ipnet::IpNet;
use sqlx::PgPool;
use thiserror::Error;
use tokio::sync::Notify;
use uuid::Uuid;

use crm_contracts::auth::AuthenticatedUser;
use crm_contracts::{ActionContext, DomainError, DomainResult, Settings};
use crm_crypto::{parse_ed25519_public_keys, CryptoError, MediaStorage, SigningKey, MIN_JWT_SECRET_CHARS};
use crm_live::LiveServices;

use crate::client_ip::{parse_trusted_proxies, TrustedProxyError};
use crate::read_rate_limit::{GatewayWriteLimiter, LoginRateLimiter, ReadRateLimiter};
use crate::request_id::{idempotency_key_from_headers, request_id_from_headers};

/// Error returned while constructing [`CrmHttpState`] from [`Settings`].
#[derive(Debug, Error)]
pub enum StateInitError {
    #[error("failed to parse PEMA_AGENT_GATEWAY_PUBLIC_KEYS: {0}")]
    GatewayPublicKeys(#[from] CryptoError),
    #[error("failed to parse PEMA_TRUSTED_PROXIES: {0}")]
    TrustedProxies(#[from] TrustedProxyError),
}

/// Shared state mounted on every Axum router of the Pema CRM backend.
#[derive(Clone)]
pub struct CrmHttpState {
    pub pool: PgPool,
    pub clinic_id: Uuid,
    pub settings: Arc<Settings>,
    pub signing_key: Arc<SigningKey>,
    pub gateway_public_keys: Arc<Vec<VerifyingKey>>,
    pub media_storage: Arc<dyn MediaStorage>,
    pub live: Arc<LiveServices>,
    pub appointment_waker: Arc<Notify>,
    pub agent_events_waker: Option<Arc<Notify>>,
    pub login_rate_limiter: Arc<LoginRateLimiter>,
    pub read_rate_limiter: Arc<ReadRateLimiter>,
    pub gateway_write_limiter: Arc<GatewayWriteLimiter>,
    pub trusted_proxies: Arc<Vec<IpNet>>,
}

impl CrmHttpState {
    /// Construct [`CrmHttpState`], parsing `PEMA_AGENT_GATEWAY_PUBLIC_KEYS` and
    /// `PEMA_TRUSTED_PROXIES` fail-closed from `settings`.
    ///
    /// When `settings.agent_gateway_public_keys` is unset or empty, `gateway_public_keys` is
    /// empty and every `/api/v1/agent-gateway/*` request returns `404 Not Found` (L2).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        pool: PgPool,
        clinic_id: Uuid,
        settings: Arc<Settings>,
        signing_key: Arc<SigningKey>,
        media_storage: Arc<dyn MediaStorage>,
        live: Arc<LiveServices>,
        appointment_waker: Arc<Notify>,
        agent_events_waker: Option<Arc<Notify>>,
    ) -> Result<Self, StateInitError> {
        let gateway_keys = parse_ed25519_public_keys(
            settings.agent_gateway_public_keys.as_deref().unwrap_or(""),
        )?;
        let trusted_proxies = parse_trusted_proxies(&settings.trusted_proxies)?;

        Ok(Self {
            pool,
            clinic_id,
            settings,
            signing_key,
            gateway_public_keys: Arc::new(gateway_keys),
            media_storage,
            live,
            appointment_waker,
            agent_events_waker,
            login_rate_limiter: Arc::new(LoginRateLimiter::new()),
            read_rate_limiter: Arc::new(ReadRateLimiter::new()),
            gateway_write_limiter: Arc::new(GatewayWriteLimiter::new()),
            trusted_proxies: Arc::new(trusted_proxies),
        })
    }

    /// Build an [`ActionContext`] for an authenticated staff user from HTTP request headers
    /// (`X-Request-Id` sanitized per SEC-18 and optional `Idempotency-Key`).
    pub fn action_context_from_user(
        &self,
        user: &AuthenticatedUser,
        headers: &HeaderMap,
    ) -> ActionContext {
        action_context_from_headers(user, headers)
    }

    /// Return the configured HS256 JWT secret, failing closed with HTTP 500 when missing or
    /// shorter than `MIN_JWT_SECRET_CHARS` (32 characters).
    pub fn jwt_secret(&self) -> DomainResult<&str> {
        let secret = self.settings.jwt_secret.as_deref().unwrap_or("");
        if secret.len() < MIN_JWT_SECRET_CHARS {
            tracing::error!("PEMA_JWT_SECRET is missing or shorter than the minimum");
            return Err(DomainError::internal(
                "Hệ thống chưa cấu hình khóa phiên đăng nhập.",
            ));
        }
        Ok(secret)
    }

    /// Whether `/api/v1/agent-gateway` is enabled (L2: `false` when no public keys are loaded).
    pub fn is_agent_gateway_enabled(&self) -> bool {
        !self.gateway_public_keys.is_empty()
    }

    /// Notify the CRM rules background loop that an appointment changed.
    pub fn wake_appointments(&self) {
        self.appointment_waker.notify_one();
    }

    /// Notify the outbound `agent-events` worker (L3: no-op when disabled).
    pub fn wake_agent_events(&self) {
        if let Some(waker) = &self.agent_events_waker {
            waker.notify_one();
        }
    }
}

/// Build an [`ActionContext`] from an [`AuthenticatedUser`] and HTTP request headers.
pub fn action_context_from_headers(
    user: &AuthenticatedUser,
    headers: &HeaderMap,
) -> ActionContext {
    user.action_context(
        request_id_from_headers(headers),
        idempotency_key_from_headers(headers),
    )
}
