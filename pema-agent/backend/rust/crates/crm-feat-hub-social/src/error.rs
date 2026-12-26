//! Error envelope for `crm-feat-hub-social`.
//!
//! Always serializes using CRM's `ErrorResponse` JSON shape (`{"error": {code, message, ...}}`)
//! with `Cache-Control: no-store`. Connector and platform errors are NEVER mapped to HTTP 401
//! (only the clinic session guard returns 401).

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use crm_contracts::{DomainError, ErrorCode};

pub type SocialResult<T> = Result<T, HubSocialError>;

#[derive(Debug, thiserror::Error)]
#[error("{inner}")]
pub struct HubSocialError {
    status: StatusCode,
    inner: DomainError,
}

impl HubSocialError {
    pub fn with_status(status: StatusCode, code: ErrorCode, message: impl Into<String>) -> Self {
        // Defense in depth: upstream/connector failures must never produce HTTP 401.
        let safe_status = if status == StatusCode::UNAUTHORIZED {
            StatusCode::BAD_GATEWAY
        } else {
            status
        };
        Self {
            status: safe_status,
            inner: DomainError::new(code, message),
        }
    }

    pub fn bad_gateway(message: impl Into<String>) -> Self {
        Self::with_status(
            StatusCode::BAD_GATEWAY,
            ErrorCode::ChannelUnavailable,
            message,
        )
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        DomainError::validation_failed(message).into()
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        DomainError::invalid_state(message).into()
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        DomainError::not_found(message).into()
    }

    pub fn message(&self) -> &str {
        &self.inner.message
    }

    pub fn status(&self) -> StatusCode {
        self.status
    }

    pub fn with_request_id(mut self, request_id: Option<String>) -> Self {
        self.inner = self.inner.with_request_id(request_id);
        self
    }
}

impl From<DomainError> for HubSocialError {
    fn from(inner: DomainError) -> Self {
        Self {
            status: inner.http_status(),
            inner,
        }
    }
}

impl IntoResponse for HubSocialError {
    fn into_response(self) -> Response {
        (
            self.status,
            [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
            Json(self.inner.to_response(None)),
        )
            .into_response()
    }
}
