//! Request body size ceiling middleware.
//!
//! 1:1 Rust port of `pema/api/body_limit.py` (SEC-17):
//! refuses any non-exempt request whose declared `Content-Length` or streamed body exceeds
//! `MAX_BODY_BYTES` (4 MiB) with HTTP 413 `ErrorCode::PayloadTooLarge`.

use axum::body::{to_bytes, Body};
use axum::extract::Request;
use axum::http::header;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crm_contracts::{DomainError, ErrorCode};

use crate::request_id::request_id_from_headers;

/// Default maximum request body size (4 MiB, matches `body_limit.py`).
pub const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

/// Vietnamese error message returned on 413 Payload Too Large.
pub const PAYLOAD_TOO_LARGE_MESSAGE: &str = "Nội dung gửi lên quá lớn.";

/// Paths exempt from the JSON body ceiling: clinical photo uploads (`PUT .../media/<id>/content`)
/// enforce their own `MEDIA_MAX_BYTES` streaming ceiling.
pub fn is_exempt(path: &str) -> bool {
    path.contains("/media/") && path.ends_with("/content")
}

/// Axum middleware enforcing `MAX_BODY_BYTES` (4 MiB).
pub async fn body_limit_middleware(request: Request, next: Next) -> Response {
    enforce_body_limit(request, next, MAX_BODY_BYTES).await
}

/// Enforce a configurable `max_bytes` body ceiling before downstream handlers parse JSON.
pub async fn enforce_body_limit(request: Request, next: Next, max_bytes: usize) -> Response {
    if is_exempt(request.uri().path()) {
        return next.run(request).await;
    }

    let req_id = request_id_from_headers(request.headers());

    // Refuse an oversized declared Content-Length without reading a single byte.
    if let Some(raw_len) = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
    {
        if let Ok(len) = raw_len.trim().parse::<usize>() {
            if len > max_bytes {
                return payload_too_large(req_id);
            }
        }
    }

    // Stream and bound chunked/undeclared bodies up to `max_bytes`; `axum::body::to_bytes`
    // aborts immediately once the limit is exceeded.
    let (parts, body) = request.into_parts();
    match to_bytes(body, max_bytes).await {
        Ok(bytes) => {
            let rebuilt = Request::from_parts(parts, Body::from(bytes));
            next.run(rebuilt).await
        }
        Err(err) => {
            let msg = err.to_string();
            if msg.contains("length limit exceeded") {
                payload_too_large(req_id)
            } else {
                DomainError::validation_failed("Dữ liệu gửi lên không hợp lệ.")
                    .with_request_id(req_id)
                    .into_response()
            }
        }
    }
}

fn payload_too_large(request_id: Option<String>) -> Response {
    DomainError::new(ErrorCode::PayloadTooLarge, PAYLOAD_TOO_LARGE_MESSAGE)
        .with_request_id(request_id)
        .into_response()
}
