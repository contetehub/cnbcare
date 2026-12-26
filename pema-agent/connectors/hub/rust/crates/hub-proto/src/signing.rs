use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// Độ lệch đồng hồ được chấp nhận, hai phía.
pub const TOLERANCE_S: i64 = 300;

pub const CONNECTOR_HEADER: &str = "X-Connector";
pub const TIMESTAMP_HEADER: &str = "X-Timestamp";
pub const SIGNATURE_HEADER: &str = "X-Signature";
pub const HUB_TIMESTAMP_HEADER: &str = "X-Hub-Timestamp";
pub const HUB_SIGNATURE_HEADER: &str = "X-Hub-Signature";

fn mac_of(key: &str, timestamp: &str, method: &str, path: &str, body: &[u8]) -> HmacSha256 {
    let mut mac =
        HmacSha256::new_from_slice(key.as_bytes()).expect("HMAC-SHA256 accepts any key length");
    mac.update(format!("{timestamp}\n{}\n{path}\n", method.to_ascii_uppercase()).as_bytes());
    mac.update(body);
    mac
}

fn sign(key: &str, method: &str, path: &str, body: &[u8], now_s: i64) -> (String, String) {
    let timestamp = now_s.to_string();
    let signature = mac_of(key, &timestamp, method, path, body)
        .finalize()
        .into_bytes();
    (timestamp, hex::encode(signature))
}

fn verify(
    key: &str,
    header_ts: Option<&str>,
    header_sig: Option<&str>,
    method: &str,
    path: &str,
    body: &[u8],
    now_s: i64,
) -> bool {
    if key.is_empty() {
        return false;
    }
    let (Some(timestamp), Some(signature)) = (header_ts, header_sig) else {
        return false;
    };
    let Ok(signed_at) = timestamp.trim().parse::<i64>() else {
        return false;
    };
    if now_s.abs_diff(signed_at) > TOLERANCE_S.unsigned_abs() {
        return false;
    }
    let Ok(signature) = hex::decode(signature.trim()) else {
        return false;
    };
    mac_of(key, timestamp, method, path, body)
        .verify_slice(&signature)
        .is_ok()
}

/// `path` là đường dẫn đầy đủ bên nhận thấy, không có query.
pub fn sign_connector(
    key: &str,
    connector: &str,
    method: &str,
    path: &str,
    body: &[u8],
    now_s: i64,
) -> Vec<(String, String)> {
    let (timestamp, signature) = sign(key, method, path, body, now_s);
    vec![
        (CONNECTOR_HEADER.to_string(), connector.to_string()),
        (TIMESTAMP_HEADER.to_string(), timestamp),
        (SIGNATURE_HEADER.to_string(), signature),
    ]
}

/// Khóa rỗng luôn bị từ chối: connector chưa cấu hình không được nhận yêu cầu nào.
#[allow(clippy::too_many_arguments)]
pub fn verify_connector(
    key: &str,
    connector: &str,
    header_connector: Option<&str>,
    header_ts: Option<&str>,
    header_sig: Option<&str>,
    method: &str,
    path: &str,
    body: &[u8],
    now_s: i64,
) -> bool {
    !connector.is_empty()
        && header_connector == Some(connector)
        && verify(key, header_ts, header_sig, method, path, body, now_s)
}

/// Chữ ký giữa CRM và hub trên `/internal/*`; cùng bản ký với `sign_connector`.
pub fn sign_hub_internal(
    key: &str,
    method: &str,
    path: &str,
    body: &[u8],
    now_s: i64,
) -> Vec<(String, String)> {
    let (timestamp, signature) = sign(key, method, path, body, now_s);
    vec![
        (HUB_TIMESTAMP_HEADER.to_string(), timestamp),
        (HUB_SIGNATURE_HEADER.to_string(), signature),
    ]
}

pub fn verify_hub_internal(
    key: &str,
    header_ts: Option<&str>,
    header_sig: Option<&str>,
    method: &str,
    path: &str,
    body: &[u8],
    now_s: i64,
) -> bool {
    verify(key, header_ts, header_sig, method, path, body, now_s)
}
