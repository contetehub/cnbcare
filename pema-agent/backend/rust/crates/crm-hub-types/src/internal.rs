//! Signature of the calls between the CRM and its own hub connectors (`/api/v1/hub-internal/*`).
//!
//! `HMAC-SHA256(key, "{ts}\n{METHOD}\n{path}\n" + body)` in lowercase hex. `path` is the full path on the wire with its
//! `?query`; behind `.nest(...)` take it from `axum::extract::OriginalUri`.

use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::secret::constant_time_eq;

/// Unix seconds at which the request was signed.
pub const HUB_INTERNAL_TS_HEADER: &str = "X-Hub-Timestamp";
/// Lowercase hex signature.
pub const HUB_INTERNAL_SIG_HEADER: &str = "X-Hub-Signature";

/// Largest accepted clock difference, in seconds, either way.
const MAX_SKEW_SECONDS: u64 = 300;

/// Sign one request.
pub fn sign_hub_internal(key: &str, ts: i64, method: &str, path: &str, body: &[u8]) -> String {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("HMAC accepts a key of any length");
    let head = format!("{ts}\n{}\n{path}\n", method.to_ascii_uppercase());
    mac.update(head.as_bytes());
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

/// Whether the two headers prove that a holder of `key` sent exactly this request within the last (or next) 300 s.
/// An empty key, a missing header or a malformed timestamp is refused.
pub fn verify_hub_internal(
    key: &str,
    ts_header: Option<&str>,
    sig_header: Option<&str>,
    method: &str,
    path: &str,
    body: &[u8],
    now: i64,
) -> bool {
    if key.is_empty() {
        return false;
    }
    let (Some(ts), Some(signature)) = (ts_header, sig_header) else {
        return false;
    };
    let Ok(ts) = ts.trim().parse::<i64>() else {
        return false;
    };
    if now.abs_diff(ts) > MAX_SKEW_SECONDS {
        return false;
    }
    let expected = sign_hub_internal(key, ts, method, path, body);
    constant_time_eq(expected.as_bytes(), signature.trim().as_bytes())
}
