//! Request identifier and idempotency header sanitization.
//!
//! 1:1 Rust port of `pema/api/request_id.py` (SEC-18):
//! only a short ASCII token matching `^[A-Za-z0-9._:-]{1,128}$` is kept; anything else
//! is silently dropped so untrusted headers cannot inject logs or abuse audit storage.

use axum::http::HeaderMap;

/// Maximum accepted length of `X-Request-Id`.
pub const MAX_REQUEST_ID_LEN: usize = 128;

/// Maximum accepted length of `Idempotency-Key` (matches `pema/api/deps.py`).
pub const MAX_IDEMPOTENCY_KEY_LEN: usize = 128;

/// Sanitize a raw `X-Request-Id` header value.
///
/// Returns `Some(String)` only when the input is 1..=128 characters of `[A-Za-z0-9._:-]`.
pub fn clean_request_id(value: Option<&str>) -> Option<String> {
    let raw = value?;
    if raw.is_empty() || raw.len() > MAX_REQUEST_ID_LEN {
        return None;
    }
    if raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    {
        Some(raw.to_string())
    } else {
        None
    }
}

/// Extract and sanitize `X-Request-Id` from an Axum `HeaderMap`.
pub fn request_id_from_headers(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get("x-request-id")?.to_str().ok()?;
    clean_request_id(Some(raw))
}

/// Extract `Idempotency-Key` from an Axum `HeaderMap`.
///
/// Empty values return `None`; values longer than `MAX_IDEMPOTENCY_KEY_LEN` are rejected
/// as `None` (callers that require strict validation can inspect the header directly).
pub fn idempotency_key_from_headers(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get("idempotency-key")?.to_str().ok()?;
    if raw.is_empty() || raw.len() > MAX_IDEMPOTENCY_KEY_LEN {
        return None;
    }
    Some(raw.to_string())
}
