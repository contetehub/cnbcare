//! Signed upload URLs (HMAC-SHA256 with purpose `pema.media.upload.v1`) and image magic-byte checks.
//!
//! Ported 1:1 from `apps/api/pema/clinic/media_signing.py`.

use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// How long an upload path stays valid (10 minutes).
pub const UPLOAD_TTL_SECONDS: i64 = 10 * 60;

const PURPOSE: &[u8] = b"pema.media.upload.v1";
const JPEG_MAGIC: &[u8] = b"\xff\xd8\xff";
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

fn derive_key(secret: &[u8]) -> [u8; 32] {
    let mut mac =
        HmacSha256::new_from_slice(secret).expect("HMAC-SHA256 accepts keys of any length");
    mac.update(PURPOSE);
    let result = mac.finalize().into_bytes();
    let mut key = [0u8; 32];
    key.copy_from_slice(&result);
    key
}

fn build_message(media_id: &str, expires: i64, size_bytes: u64, mime: &str) -> String {
    format!("{media_id}|{expires}|{size_bytes}|{mime}")
}

/// Unix seconds at which an upload path issued at `now` stops working.
pub fn expiry_for(now: DateTime<Utc>) -> i64 {
    now.timestamp() + UPLOAD_TTL_SECONDS
}

/// Compute lowercase hex HMAC-SHA256 upload signature bound to `(media_id, expires, size_bytes, mime)`.
pub fn sign_upload(
    secret: &[u8],
    media_id: &str,
    expires: i64,
    size_bytes: u64,
    mime: &str,
) -> String {
    let key = derive_key(secret);
    let msg = build_message(media_id, expires, size_bytes, mime);
    let mut mac =
        HmacSha256::new_from_slice(&key).expect("HMAC-SHA256 accepts 32-byte derived key");
    mac.update(msg.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// Returns `true` when `signature` is a valid lowercase hex HMAC for these exact parameters
/// (verified in constant time) and `now` has not passed `expires`.
pub fn verify_upload(
    secret: &[u8],
    media_id: &str,
    expires: i64,
    size_bytes: u64,
    mime: &str,
    signature: &str,
    now: DateTime<Utc>,
) -> bool {
    // Reject non-64-char or uppercase hex so comparison matches Python's `hmac.compare_digest`
    // against lowercase `hexdigest()`.
    if signature.len() != 64 || signature.bytes().any(|b| b.is_ascii_uppercase()) {
        return false;
    }
    let Ok(sig_bytes) = hex::decode(signature) else {
        return false;
    };

    let key = derive_key(secret);
    let msg = build_message(media_id, expires, size_bytes, mime);
    let mut mac =
        HmacSha256::new_from_slice(&key).expect("HMAC-SHA256 accepts 32-byte derived key");
    mac.update(msg.as_bytes());

    mac.verify_slice(&sig_bytes).is_ok() && now.timestamp() <= expires
}

/// Check that the leading bytes of a file match the magic signature of `mime`
/// (`image/jpeg`, `image/png`, or `image/webp`).
pub fn matches_signature(mime: &str, head: &[u8]) -> bool {
    match mime {
        "image/jpeg" => head.starts_with(JPEG_MAGIC),
        "image/png" => head.starts_with(PNG_MAGIC),
        "image/webp" => head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP",
        _ => false,
    }
}
