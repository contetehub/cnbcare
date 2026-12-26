//! HTTP error mapping for MISA routes.
//!
//! Preserves the standard CRM `{ "error": { code, message, details, request_id } }` envelope
//! while allowing HTTP 502 Bad Gateway for upstream MISA failures. Upstream MISA errors are
//! strictly mapped to 422 or 502 and NEVER produce HTTP 401 (reserved exclusively for CRM staff
//! session expiration).

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use crm_contracts::{DomainError, ErrorCode};
use crm_hub_types::HubSecretError;

use crate::misa_api::MisaApiError;

pub type MisaResult<T> = Result<T, MisaError>;

#[derive(Debug, thiserror::Error)]
#[error("{inner}")]
pub struct MisaError {
    status: StatusCode,
    inner: DomainError,
}

impl MisaError {
    pub fn with_status(status: StatusCode, code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            status,
            inner: DomainError::new(code, message),
        }
    }

    /// Upstream MISA could not be reached or answered with an unusable/ambiguous response.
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

    pub fn with_request_id(mut self, request_id: Option<String>) -> Self {
        self.inner = self.inner.with_request_id(request_id);
        self
    }
}

impl From<DomainError> for MisaError {
    fn from(inner: DomainError) -> Self {
        Self {
            status: inner.http_status(),
            inner,
        }
    }
}

impl From<MisaApiError> for MisaError {
    fn from(err: MisaApiError) -> Self {
        match err {
            MisaApiError::AuthRefused(msg)
            | MisaApiError::Expired(msg)
            | MisaApiError::Refused(msg) => Self::invalid(msg),
            MisaApiError::Unavailable(msg)
            | MisaApiError::Contract(msg)
            | MisaApiError::UnknownOutcome(msg) => Self::bad_gateway(msg),
        }
    }
}

impl From<HubSecretError> for MisaError {
    fn from(err: HubSecretError) -> Self {
        tracing::error!(error = %err, "MISA secret could not be sealed or opened");
        Self::conflict(
            "Không mở được khóa kết nối MISA đang lưu. Hãy nhập lại ClientID và mã kết nối trong phần cấu hình.",
        )
    }
}

impl IntoResponse for MisaError {
    fn into_response(self) -> Response {
        (
            self.status,
            [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
            Json(self.inner.to_response(None)),
        )
            .into_response()
    }
}
