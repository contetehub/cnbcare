//! Custom Axum extractors and pure-Rust cookie helpers.
//!
//! - `AppJson<T>`, `AppQuery<T>`, `AppPath<T>`: map every parse/deserialization error to
//!   HTTP 422 `DomainError::validation_failed("Dữ liệu gửi lên không hợp lệ.")` without ever
//!   echoing raw input values (PII protection, matches `pema/api/errors.py`).
//! - `CurrentUser(AuthenticatedUser)`: reuses `AuthenticatedUser` stored in request extensions
//!   by `staff_session_middleware` (zero duplicate DB queries), otherwise verifies the session
//!   cookie once and caches it in extensions.
//! - `AuthCtx(ActionContext)`: builds `ActionContext` from `CurrentUser` + `X-Request-Id` +
//!   `Idempotency-Key`.
//! - `ClientIp(String)`: resolves the client IP respecting `dashboard_behind_proxy` and
//!   `trusted_proxies`.
//! - Pure-Rust cookie helpers on `HeaderMap` (`extract_cookie`, `build_set_cookie_header`,
//!   `build_clear_cookie_header`).

use std::convert::Infallible;

use async_trait::async_trait;
use axum::extract::{FromRef, FromRequest, FromRequestParts, Path, Query, Request};
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::request::Parts;
use serde::de::DeserializeOwned;

use crm_contracts::auth::AuthenticatedUser;
use crm_contracts::{ActionContext, DomainError};

use crate::auth_service::{self, NOT_SIGNED_IN_MESSAGE};
use crate::client_ip::{peer_ip_from_extensions, resolve_client_ip};
use crate::request_id::request_id_from_headers;
use crate::state::{action_context_from_headers, CrmHttpState};

/// Standard Vietnamese validation error message (never echoes PII input values).
pub const VALIDATION_FAILED_MESSAGE: &str = "Dữ liệu gửi lên không hợp lệ.";

/// Extract a named cookie value from all `Cookie` request headers.
pub fn extract_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    for raw in headers.get_all(header::COOKIE) {
        let Ok(header_str) = raw.to_str() else {
            continue;
        };
        for part in header_str.split(';') {
            let trimmed = part.trim();
            if let Some((cookie_name, cookie_value)) = trimmed.split_once('=') {
                if cookie_name.trim() == name {
                    return Some(cookie_value.trim().to_string());
                }
            }
        }
    }
    None
}

/// Build a `Set-Cookie` header value with `HttpOnly; SameSite=Lax; Path=/; Max-Age=<secs>`
/// and optional `; Secure` flag (from `settings.cookie_secure()`).
pub fn build_set_cookie_header(
    name: &str,
    value: &str,
    max_age_seconds: i64,
    secure: bool,
) -> Result<HeaderValue, DomainError> {
    let clamped = max_age_seconds.max(0);
    let mut raw = format!("{name}={value}; HttpOnly; SameSite=Lax; Path=/; Max-Age={clamped}");
    if secure {
        raw.push_str("; Secure");
    }
    HeaderValue::from_str(&raw)
        .map_err(|_| DomainError::internal("Không thể tạo cookie phiên đăng nhập."))
}

/// Build a `Set-Cookie` header value that immediately expires and clears the session cookie.
pub fn build_clear_cookie_header(name: &str, secure: bool) -> Result<HeaderValue, DomainError> {
    let mut raw = format!(
        "{name}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT"
    );
    if secure {
        raw.push_str("; Secure");
    }
    HeaderValue::from_str(&raw)
        .map_err(|_| DomainError::internal("Không thể xóa cookie phiên đăng nhập."))
}

/// JSON body extractor returning HTTP 422 `ErrorResponse` without echoing PII values.
#[derive(Debug, Clone)]
pub struct AppJson<T>(pub T);

#[async_trait]
impl<S, T> FromRequest<S> for AppJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = DomainError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let req_id = request_id_from_headers(req.headers());
        match axum::Json::<T>::from_request(req, state).await {
            Ok(axum::Json(value)) => Ok(Self(value)),
            Err(_) => Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE)
                .with_request_id(req_id)),
        }
    }
}

/// Query string extractor returning HTTP 422 `ErrorResponse` without echoing PII values.
#[derive(Debug, Clone)]
pub struct AppQuery<T>(pub T);

#[async_trait]
impl<S, T> FromRequestParts<S> for AppQuery<T>
where
    S: Send + Sync,
    T: DeserializeOwned + Send,
{
    type Rejection = DomainError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let req_id = request_id_from_headers(&parts.headers);
        match Query::<T>::from_request_parts(parts, state).await {
            Ok(Query(value)) => Ok(Self(value)),
            Err(_) => Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE)
                .with_request_id(req_id)),
        }
    }
}

/// Path parameter extractor returning HTTP 422 `ErrorResponse` without echoing PII values.
#[derive(Debug, Clone)]
pub struct AppPath<T>(pub T);

#[async_trait]
impl<S, T> FromRequestParts<S> for AppPath<T>
where
    S: Send + Sync,
    T: DeserializeOwned + Send,
{
    type Rejection = DomainError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let req_id = request_id_from_headers(&parts.headers);
        match Path::<T>::from_request_parts(parts, state).await {
            Ok(Path(value)) => Ok(Self(value)),
            Err(_) => Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE)
                .with_request_id(req_id)),
        }
    }
}

/// Sanitized `X-Request-Id` header extractor (infallible).
#[derive(Debug, Clone)]
pub struct RequestId(pub Option<String>);

#[async_trait]
impl<S> FromRequestParts<S> for RequestId
where
    S: Send + Sync,
{
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(request_id_from_headers(&parts.headers)))
    }
}

/// Client IP address extractor respecting `dashboard_behind_proxy` and `trusted_proxies`.
#[derive(Debug, Clone)]
pub struct ClientIp(pub String);

#[async_trait]
impl<S> FromRequestParts<S> for ClientIp
where
    S: Send + Sync,
    CrmHttpState: FromRef<S>,
{
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let crm = CrmHttpState::from_ref(state);
        let peer_ip = peer_ip_from_extensions(&parts.extensions);
        let xff = parts
            .headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok());
        let ip = resolve_client_ip(
            peer_ip,
            xff,
            crm.settings.dashboard_behind_proxy,
            &crm.trusted_proxies,
        );
        Ok(Self(ip))
    }
}

/// Verified staff user extractor backed by the `pema_session` HttpOnly JWT cookie + DB row.
///
/// Reuses any [`AuthenticatedUser`] already verified by [`crate::middleware::staff_session_middleware`]
/// in request extensions without querying Postgres a second time.
#[derive(Debug, Clone)]
pub struct CurrentUser(pub AuthenticatedUser);

#[async_trait]
impl<S> FromRequestParts<S> for CurrentUser
where
    S: Send + Sync,
    CrmHttpState: FromRef<S>,
{
    type Rejection = DomainError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        if let Some(cached) = parts.extensions.get::<AuthenticatedUser>() {
            return Ok(Self(cached.clone()));
        }

        let req_id = request_id_from_headers(&parts.headers);
        let crm = CrmHttpState::from_ref(state);
        let token = extract_cookie(&parts.headers, &crm.settings.session_cookie_name);

        let user = auth_service::verify_session_token(&crm, token.as_deref())
            .await
            .map_err(|err| err.with_request_id(req_id.clone()))?;

        match user {
            Some(authed) => {
                parts.extensions.insert(authed.clone());
                Ok(Self(authed))
            }
            None => Err(DomainError::unauthenticated(NOT_SIGNED_IN_MESSAGE).with_request_id(req_id)),
        }
    }
}

/// [`ActionContext`] extractor for authenticated staff routes (`CurrentUser` + `X-Request-Id`
/// + `Idempotency-Key`).
#[derive(Debug, Clone)]
pub struct AuthCtx(pub ActionContext);

#[async_trait]
impl<S> FromRequestParts<S> for AuthCtx
where
    S: Send + Sync,
    CrmHttpState: FromRef<S>,
{
    type Rejection = DomainError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let CurrentUser(user) = CurrentUser::from_request_parts(parts, state).await?;
        Ok(Self(action_context_from_headers(&user, &parts.headers)))
    }
}
