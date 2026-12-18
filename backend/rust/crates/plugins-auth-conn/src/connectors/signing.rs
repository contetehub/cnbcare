//! HMAC-SHA256 signing and verification for the connector protocol
//! (`docs/CONNECTOR-PROTOCOL.md` section 1), both directions.
//!
//! Headers:
//! - `X-Connector`: connector name
//! - `X-Timestamp`: unix seconds
//! - `X-Signature`: lowercase hex `HMAC-SHA256(key, "{timestamp}\n{METHOD}\n{path}\n" + raw_body)`

use axum::http::HeaderMap;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::Utc;
use hmac::{Hmac, Mac};
use rand::RngCore;
#[cfg(feature = "zalo-tools")]
use sha2::Digest;
use sha2::Sha256;

pub const TOLERANCE_S: i64 = 300;
pub const KEY_BYTES: usize = 32;

type HmacSha256 = Hmac<Sha256>;

/// Constant-time byte slice equality check.
pub(crate) fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

#[cfg(feature = "zalo-tools")]
pub(crate) fn sha256_hex(data: impl AsRef<[u8]>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data.as_ref());
    hex::encode(hasher.finalize())
}

/// Generates 32 random bytes encoded as base64url without padding.
pub fn new_key() -> String {
    let mut raw = [0u8; KEY_BYTES];
    rand::thread_rng().fill_bytes(&mut raw);
    URL_SAFE_NO_PAD.encode(raw)
}

/// Computes lowercase hex `HMAC-SHA256(key.as_bytes(), "{timestamp}\n{METHOD}\n{path}\n" + body)`.
pub fn signature(key: &str, timestamp: i64, method: &str, path: &str, body: &[u8]) -> String {
    let prefix = format!("{timestamp}\n{}\n{path}\n", method.to_ascii_uppercase());
    let mut mac =
        HmacSha256::new_from_slice(key.as_bytes()).expect("HMAC-SHA256 accepts any key length");
    mac.update(prefix.as_bytes());
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

/// Builds the three signing headers (`X-Connector`, `X-Timestamp`, `X-Signature`) at the current time.
pub fn signed_headers(
    key: &str,
    connector: &str,
    method: &str,
    path: &str,
    body: &[u8],
) -> [(&'static str, String); 3] {
    signed_headers_at(key, connector, method, path, body, Utc::now().timestamp())
}

/// Builds the three signing headers at an explicit unix timestamp.
pub fn signed_headers_at(
    key: &str,
    connector: &str,
    method: &str,
    path: &str,
    body: &[u8],
    timestamp: i64,
) -> [(&'static str, String); 3] {
    [
        ("X-Connector", connector.to_string()),
        ("X-Timestamp", timestamp.to_string()),
        ("X-Signature", signature(key, timestamp, method, path, body)),
    ]
}

/// Extracts the claimed connector name from `X-Connector` header.
pub fn connector_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-connector")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .filter(|s| !s.is_empty())
}

/// Verifies `X-Timestamp` (within `±300s`) and `X-Signature` in constant time.
pub fn verify(key: &str, headers: &HeaderMap, method: &str, path: &str, body: &[u8]) -> bool {
    verify_at(key, headers, method, path, body, Utc::now().timestamp())
}

/// Verifies `X-Timestamp` and `X-Signature` against an explicit `now_ts` in constant time.
pub fn verify_at(
    key: &str,
    headers: &HeaderMap,
    method: &str,
    path: &str,
    body: &[u8],
    now_ts: i64,
) -> bool {
    if key.is_empty() {
        return false;
    }
    let Some(raw_timestamp) = headers.get("x-timestamp").and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let Some(given) = headers.get("x-signature").and_then(|v| v.to_str().ok()) else {
        return false;
    };
    if raw_timestamp.is_empty() || given.is_empty() {
        return false;
    }
    let Ok(timestamp) = raw_timestamp.trim().parse::<i64>() else {
        return false;
    };
    if (now_ts - timestamp).abs() > TOLERANCE_S {
        return false;
    }

    let expected = signature(key, timestamp, method, path, body);
    let normalized_given = given.trim().to_ascii_lowercase();
    ct_eq(expected.as_bytes(), normalized_given.as_bytes())
}
