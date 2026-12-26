use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use hub_proto::HubError;
use hub_store::StoreError;
use serde_json::json;

/// Lỗi trả về cho callback Agent (`CONNECTOR-PROTOCOL.md` mục 4).
#[derive(Debug)]
pub struct ConnectorApiError(pub HubError);

impl From<HubError> for ConnectorApiError {
    fn from(err: HubError) -> Self {
        Self(err)
    }
}

impl From<StoreError> for ConnectorApiError {
    fn from(err: StoreError) -> Self {
        Self(HubError::from(err))
    }
}

impl IntoResponse for ConnectorApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.0.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let body = json!({
            "error": self.0.message,
            "code": self.0.code,
            "retryable": self.0.retryable,
            "retry_after_s": self.0.retry_after_s,
        });
        (status, Json(body)).into_response()
    }
}

/// Lỗi trả về cho giao diện quản trị `/v1/plugins/{plugin}/*`.
#[derive(Debug)]
pub struct AdminApiError(pub HubError);

impl AdminApiError {
    pub fn unauthorized(msg: impl Into<String>) -> Self {
        Self(HubError::new(401, "UNAUTHORIZED", msg))
    }

    pub fn forbidden(msg: impl Into<String>) -> Self {
        Self(HubError::new(403, "FORBIDDEN", msg))
    }

    pub fn unavailable(msg: impl Into<String>) -> Self {
        Self(HubError::unavailable(msg))
    }
}

impl From<HubError> for AdminApiError {
    fn from(err: HubError) -> Self {
        Self(err)
    }
}

impl From<StoreError> for AdminApiError {
    fn from(err: StoreError) -> Self {
        Self(HubError::from(err))
    }
}

impl IntoResponse for AdminApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.0.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let body = json!({
            "detail": self.0.message,
            "error": {
                "code": self.0.code,
                "message": self.0.message,
            }
        });
        (status, Json(body)).into_response()
    }
}

/// Lỗi trả về cho API nội bộ `/internal/v1/*` và webhook.
#[derive(Debug)]
pub struct InternalApiError(pub HubError);

impl InternalApiError {
    pub fn unauthorized() -> Self {
        Self(HubError::new(401, "UNAUTHORIZED", "Chữ ký nội bộ không hợp lệ."))
    }
}

impl From<HubError> for InternalApiError {
    fn from(err: HubError) -> Self {
        Self(err)
    }
}

impl From<StoreError> for InternalApiError {
    fn from(err: StoreError) -> Self {
        Self(HubError::from(err))
    }
}

impl IntoResponse for InternalApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.0.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let body = json!({
            "error": {
                "code": self.0.code,
                "message": self.0.message,
            }
        });
        (status, Json(body)).into_response()
    }
}
