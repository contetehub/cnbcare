//! Public GHTK webhook callback route `/hub/webhooks/ghtk/:webhook_secret`, mounted under `/api/v1`.

use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use crm_auth_http::{request_id_from_headers, AppPath, CrmHttpState, MAX_BODY_BYTES};
use crm_contracts::ErrorCode;
use serde_json::{Map, Value};

use crate::error::{HubError, HubResult};
use crate::service;

/// Public GHTK status callback. Authenticates via constant-time comparison on `:webhook_secret`.
pub fn router() -> Router<CrmHttpState> {
    Router::new().route("/hub/webhooks/ghtk/:webhook_secret", post(receive_webhook))
}

#[derive(Debug, Clone, Copy)]
enum PayloadKind {
    Json,
    FormUrlEncoded,
}

fn detect_payload_kind(headers: &axum::http::HeaderMap) -> HubResult<PayloadKind> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    match content_type.as_str() {
        "application/json" => Ok(PayloadKind::Json),
        "application/x-www-form-urlencoded" => Ok(PayloadKind::FormUrlEncoded),
        _ => Err(HubError::with_status(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ErrorCode::ValidationFailed,
            "Webhook GHTK chỉ hỗ trợ application/json hoặc application/x-www-form-urlencoded.",
        )),
    }
}

fn parse_body(kind: PayloadKind, bytes: &[u8]) -> HubResult<Value> {
    match kind {
        PayloadKind::Json => serde_json::from_slice::<Value>(bytes).map_err(|_| {
            HubError::with_status(
                StatusCode::BAD_REQUEST,
                ErrorCode::ValidationFailed,
                "Nội dung JSON của webhook không hợp lệ.",
            )
        }),
        PayloadKind::FormUrlEncoded => {
            let mut map = Map::new();
            for (key, value) in url::form_urlencoded::parse(bytes) {
                map.insert(key.into_owned(), Value::String(value.into_owned()));
            }
            if map.is_empty() {
                return Err(HubError::with_status(
                    StatusCode::BAD_REQUEST,
                    ErrorCode::ValidationFailed,
                    "Nội dung form của webhook không hợp lệ.",
                ));
            }
            Ok(Value::Object(map))
        }
    }
}

async fn receive_webhook(
    State(state): State<CrmHttpState>,
    AppPath(webhook_secret): AppPath<String>,
    req: Request,
) -> HubResult<Json<Value>> {
    let request_id = request_id_from_headers(req.headers());
    let result: HubResult<Value> = async {
        service::verify_webhook_secret(&state, &webhook_secret).await?;
        let kind = detect_payload_kind(req.headers())?;
        let bytes = to_bytes(req.into_body(), MAX_BODY_BYTES)
            .await
            .map_err(|_| {
                HubError::with_status(
                    StatusCode::BAD_REQUEST,
                    ErrorCode::ValidationFailed,
                    "Không đọc được nội dung webhook.",
                )
            })?;
        let payload = parse_body(kind, &bytes)?;
        service::process_webhook(&state, payload).await
    }
    .await;
    result
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}
