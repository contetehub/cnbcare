//! HMAC signing shared by both directions of the bridge protocol
//! (plugin -> bridge requests, bridge -> plugin events).

use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

pub const TIMESTAMP_HEADER: &str = "x-contete-timestamp";
pub const SIGNATURE_HEADER: &str = "x-contete-signature";
pub const TOLERANCE_SECONDS: i64 = 300;

/// Compute lowercase hex `HMAC-SHA256(secret, "{timestamp}.{body}")`.
pub fn compute_signature(secret: &str, timestamp: i64, body: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
        .expect("HMAC-SHA256 accepts keys of any length");
    let prefix = format!("{timestamp}.");
    mac.update(prefix.as_bytes());
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

/// Headers to attach to an outgoing request or event.
pub fn signed_headers(secret: &str, body: &[u8], now_s: i64) -> Vec<(String, String)> {
    vec![
        ("X-Contete-Timestamp".to_string(), now_s.to_string()),
        (
            "X-Contete-Signature".to_string(),
            compute_signature(secret, now_s, body),
        ),
    ]
}

/// Constant-time HMAC verification; returns `false` on missing header,
/// malformed value, stale timestamp, or signature mismatch.
pub fn verify_bridge_signature(
    secret: &str,
    headers: &http::HeaderMap,
    body: &[u8],
    now_s: i64,
) -> bool {
    if secret.is_empty() {
        return false;
    }
    let Some(raw_timestamp) = headers
        .get(TIMESTAMP_HEADER)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let Some(raw_signature) = headers
        .get(SIGNATURE_HEADER)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let raw_timestamp = raw_timestamp.trim();
    let raw_signature = raw_signature.trim();
    if raw_timestamp.is_empty() || raw_signature.is_empty() {
        return false;
    }
    let Ok(timestamp) = raw_timestamp.parse::<i64>() else {
        return false;
    };
    if now_s.abs_diff(timestamp) > TOLERANCE_SECONDS as u64 {
        return false;
    }
    let Ok(provided_bytes) = hex::decode(raw_signature) else {
        return false;
    };
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
        .expect("HMAC-SHA256 accepts keys of any length");
    let prefix = format!("{timestamp}.");
    mac.update(prefix.as_bytes());
    mac.update(body);
    mac.verify_slice(&provided_bytes).is_ok()
}
