//! Error of the GHTK routes: the CRM envelope plus the statuses `ErrorCode` cannot express (400, 415, 502).

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use crm_contracts::{DomainError, ErrorCode};
use crm_hub_types::HubSecretError;

use crate::carrier::CarrierError;

pub type HubResult<T> = Result<T, HubError>;

#[derive(Debug, thiserror::Error)]
#[error("{inner}")]
pub struct HubError {
    status: StatusCode,
    inner: DomainError,
}

impl HubError {
    pub fn with_status(status: StatusCode, code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            status,
            inner: DomainError::new(code, message),
        }
    }

    /// GHTK could not be reached, or answered something unusable.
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

    pub fn message(&self) -> &str {
        &self.inner.message
    }

    pub fn with_request_id(mut self, request_id: Option<String>) -> Self {
        self.inner = self.inner.with_request_id(request_id);
        self
    }
}

impl From<DomainError> for HubError {
    fn from(inner: DomainError) -> Self {
        Self {
            status: inner.http_status(),
            inner,
        }
    }
}

impl From<CarrierError> for HubError {
    fn from(err: CarrierError) -> Self {
        match err {
            CarrierError::Refused(message) => Self::invalid(message),
            CarrierError::PartnerIdExists => {
                Self::invalid("GHTK đã có vận đơn mang mã này. Hãy đối chiếu trên trang GHTK.")
            }
            CarrierError::Unavailable(message) => Self::bad_gateway(message),
            CarrierError::UnknownOutcome => Self::bad_gateway(
                "GHTK không trả lời nên chưa rõ kết quả. Hãy tra cứu, không gửi lại.",
            ),
        }
    }
}

impl From<HubSecretError> for HubError {
    fn from(err: HubSecretError) -> Self {
        tracing::error!(error = %err, "GHTK secret could not be sealed or opened");
        Self::conflict("Không mở được token GHTK đang lưu. Hãy nhập lại token trong phần cấu hình.")
    }
}

impl IntoResponse for HubError {
    fn into_response(self) -> Response {
        (
            self.status,
            [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
            Json(self.inner.to_response(None)),
        )
            .into_response()
    }
}
