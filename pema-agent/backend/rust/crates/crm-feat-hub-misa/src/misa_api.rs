//! MISA AMIS Kế toán v1 HTTP client (`https://developer.misa.vn/apis/amiskt/v1/*`).
//!
//! Security & reliability invariants:
//! - Calls only the fixed official MISA AMIS v1 base URL; never follows redirects.
//! - Caps response body size (`MAX_JSON_BYTES`) and checks `application/json` content type.
//! - Never maps any MISA error to HTTP 401 (callers map `MisaApiError` to 422/502 or voucher state).
//! - Write calls (`save`) never auto-retry on transport/timeout/5xx/unreadable responses and always
//!   report `MisaApiError::UnknownOutcome` so the voucher is never duplicated blindly.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use crm_hub_types::HubMisaVoucherLine;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, CONTENT_TYPE};
use reqwest::{Client, StatusCode};
use serde_json::{json, Value};
use url::Url;
use uuid::Uuid;

const MISA_BASE_URL: &str = "https://developer.misa.vn/apis/amiskt/v1/";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_JSON_BYTES: usize = 2_000_000;
const MAX_TOKEN_BYTES: usize = 8_192;
const MAX_TOKEN_TTL_SECONDS: i64 = 86_400;
const MAX_ERROR_CHARS: usize = 240;
const DICTIONARY_PAGE_SIZE: usize = 100;
const DICTIONARY_MAX_PAGES: usize = 20;

const HEADER_CLIENT_ID: HeaderName = HeaderName::from_static("clientid");
const HEADER_ACCESS_TOKEN: HeaderName = HeaderName::from_static("x-misa-accesstoken");

const EXPIRED_ERROR_CODES: &[&str] = &["ExpiredToken", "InvalidToken", "InvalidAccessToken"];

/// Decrypted MISA credentials for one clinic. Deliberately does not implement `Debug`.
pub struct MisaCredentials {
    pub client_id: String,
    pub access_code: String,
    pub org_company_code: String,
    pub branch_id: Option<String>,
    pub stock_id: Option<String>,
}

/// Active MISA access token. Deliberately does not implement `Debug`.
pub struct MisaToken {
    pub value: String,
    pub expires_at: DateTime<Utc>,
}

/// Sales voucher payload to submit to MISA AMIS v1 `save`.
pub struct SaveVoucherRequest<'a> {
    pub voucher_id: Uuid,
    pub ref_no: &'a str,
    pub order_date: &'a str,
    pub customer_code: &'a str,
    pub customer_name: &'a str,
    pub total_vnd: i64,
    pub lines: &'a [HubMisaVoucherLine],
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum MisaApiError {
    /// MISA rejected credentials or permissions before accepting the request.
    #[error("MISA authentication refused: {0}")]
    AuthRefused(String),
    /// MISA reported the access token expired or invalid.
    #[error("MISA token expired: {0}")]
    Expired(String),
    /// MISA explicitly refused the request (business/validation error).
    #[error("MISA refused request: {0}")]
    Refused(String),
    /// MISA could not be reached for a read/auth call.
    #[error("MISA unavailable: {0}")]
    Unavailable(String),
    /// MISA returned an unexpected response shape for a read/auth call.
    #[error("MISA contract error: {0}")]
    Contract(String),
    /// A write call left the server and no definitive confirmation/refusal came back.
    #[error("MISA write outcome unknown: {0}")]
    UnknownOutcome(String),
}

impl MisaApiError {
    pub fn user_message(&self) -> &str {
        match self {
            Self::AuthRefused(m)
            | Self::Expired(m)
            | Self::Refused(m)
            | Self::Unavailable(m)
            | Self::Contract(m)
            | Self::UnknownOutcome(m) => m.as_str(),
        }
    }
}

fn http_client() -> Result<&'static Client, MisaApiError> {
    static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(REQUEST_TIMEOUT)
                .connect_timeout(CONNECT_TIMEOUT)
                .build()
                .ok()
        })
        .as_ref()
        .ok_or_else(|| {
            MisaApiError::Unavailable("Không khởi tạo được kết nối tới MISA.".to_string())
        })
}

fn endpoint_url(route: &str) -> Result<Url, MisaApiError> {
    let base = Url::parse(MISA_BASE_URL)
        .map_err(|_| MisaApiError::Contract("Địa chỉ API MISA không hợp lệ.".to_string()))?;
    base.join(route)
        .map_err(|_| MisaApiError::Contract("Đường dẫn API MISA không hợp lệ.".to_string()))
}

fn sanitize_message(raw: &str) -> String {
    raw.chars()
        .filter(|ch| !ch.is_control() || *ch == ' ')
        .take(MAX_ERROR_CHARS)
        .collect::<String>()
        .trim()
        .to_string()
}

fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn parse_misa_expiry(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    let normalized = trimmed.replace(' ', "T");
    let with_offset = if normalized.ends_with('Z')
        || normalized.ends_with('z')
        || normalized
            .get(normalized.len().saturating_sub(6)..)
            .is_some_and(|tail| {
                (tail.starts_with('+') || tail.starts_with('-')) && tail.as_bytes().get(3) == Some(&b':')
            })
    {
        normalized
    } else {
        format!("{normalized}+07:00")
    };
    DateTime::parse_from_rfc3339(&with_offset)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn is_valid_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_TOKEN_BYTES
        && value
            .bytes()
            .all(|byte| (0x21..=0x7e).contains(&byte))
        && !matches!(value, "null" | "false" | "undefined")
}

async fn read_bounded_body(
    mut response: reqwest::Response,
    is_write: bool,
) -> Result<Vec<u8>, MisaApiError> {
    let mut buf = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| {
        if is_write {
            MisaApiError::UnknownOutcome(
                "Kết nối tới MISA bị gián đoạn khi nhận kết quả gửi chứng từ. Đối soát trước, không gửi lại."
                    .to_string(),
            )
        } else {
            MisaApiError::Unavailable("MISA đóng kết nối giữa chừng. Hãy thử lại sau.".to_string())
        }
    })? {
        if buf.len().saturating_add(chunk.len()) > MAX_JSON_BYTES {
            return Err(if is_write {
                MisaApiError::UnknownOutcome(
                    "Phản hồi từ MISA vượt quá giới hạn kích thước. Đối soát trước, không gửi lại."
                        .to_string(),
                )
            } else {
                MisaApiError::Contract("Phản hồi từ MISA quá lớn.".to_string())
            });
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

async fn post_misa(
    creds: &MisaCredentials,
    route: &str,
    body: &Value,
    token: Option<&str>,
    is_write: bool,
) -> Result<Value, MisaApiError> {
    let client = http_client()?;
    let url = endpoint_url(route)?;

    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let client_id_hdr = HeaderValue::from_str(creds.client_id.trim()).map_err(|_| {
        MisaApiError::AuthRefused("ClientID MISA chứa ký tự không hợp lệ.".to_string())
    })?;
    headers.insert(HEADER_CLIENT_ID, client_id_hdr);
    if let Some(tok) = token {
        let tok_hdr = HeaderValue::from_str(tok.trim()).map_err(|_| {
            MisaApiError::Expired("Phiên MISA không hợp lệ. Hãy xác thực lại.".to_string())
        })?;
        headers.insert(HEADER_ACCESS_TOKEN, tok_hdr);
    }

    let response = client
        .post(url)
        .headers(headers)
        .json(body)
        .send()
        .await
        .map_err(|err| {
            tracing::warn!(route, is_write, timeout = err.is_timeout(), "MISA HTTP request failed");
            if is_write {
                MisaApiError::UnknownOutcome(
                    "MISA không trả lời khi gửi chứng từ. Đối soát trước, không gửi lại."
                        .to_string(),
                )
            } else if err.is_timeout() {
                MisaApiError::Unavailable("MISA không phản hồi trong thời gian chờ.".to_string())
            } else {
                MisaApiError::Unavailable("Không kết nối được tới máy chủ MISA.".to_string())
            }
        })?;

    let status = response.status();
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    // Never leak HTTP 401 from MISA: map upstream 401/403 explicitly to Expired / AuthRefused.
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return Err(if token.is_some() {
            MisaApiError::Expired(
                "Phiên MISA hết hạn hoặc không đủ quyền. Kiểm tra mã kết nối và quyền ứng dụng."
                    .to_string(),
            )
        } else {
            MisaApiError::AuthRefused(
                "MISA từ chối ClientID hoặc mã kết nối (access_code). Kiểm tra lại cấu hình."
                    .to_string(),
            )
        });
    }

    if status.is_server_error() {
        return Err(if is_write {
            MisaApiError::UnknownOutcome(format!(
                "MISA trả về lỗi máy chủ HTTP {}. Đối soát trước, không gửi lại.",
                status.as_u16()
            ))
        } else {
            MisaApiError::Unavailable(format!(
                "Máy chủ MISA gặp sự cố HTTP {}. Hãy thử lại sau.",
                status.as_u16()
            ))
        });
    }

    let raw_bytes = read_bounded_body(response, is_write).await?;

    if !status.is_success() {
        let detail = serde_json::from_slice::<Value>(&raw_bytes)
            .ok()
            .and_then(|v| {
                non_empty_str(v.get("ErrorMessage"))
                    .or_else(|| non_empty_str(v.get("ErrorCode")))
                    .map(sanitize_message)
            })
            .filter(|s| !s.is_empty());
        let msg = match detail {
            Some(d) => format!("MISA từ chối (HTTP {}): {d}", status.as_u16()),
            None => format!(
                "MISA từ chối yêu cầu (HTTP {}). Kiểm tra dữ liệu, quyền hoặc hạn mức.",
                status.as_u16()
            ),
        };
        return Err(MisaApiError::Refused(msg));
    }

    if !content_type.starts_with("application/json") {
        return Err(if is_write {
            MisaApiError::UnknownOutcome(
                "MISA trả về định dạng không phải JSON sau khi gửi chứng từ. Đối soát trước, không gửi lại."
                    .to_string(),
            )
        } else {
            MisaApiError::Contract("MISA không trả về dữ liệu JSON hợp lệ.".to_string())
        });
    }

    let envelope: Value = serde_json::from_slice(&raw_bytes).map_err(|_| {
        if is_write {
            MisaApiError::UnknownOutcome(
                "Không đọc được phản hồi JSON từ MISA sau khi gửi chứng từ. Đối soát trước, không gửi lại."
                    .to_string(),
            )
        } else {
            MisaApiError::Contract("Phản hồi JSON từ MISA không đọc được.".to_string())
        }
    })?;

    let Some(obj) = envelope.as_object() else {
        return Err(if is_write {
            MisaApiError::UnknownOutcome(
                "Phản hồi từ MISA không đúng cấu trúc v1. Đối soát trước, không gửi lại."
                    .to_string(),
            )
        } else {
            MisaApiError::Contract("Phản hồi từ MISA không đúng hợp đồng v1.".to_string())
        });
    };

    let err_code = non_empty_str(obj.get("ErrorCode")).map(sanitize_message);
    let err_msg = non_empty_str(obj.get("ErrorMessage")).map(sanitize_message);

    if let Some(ref code) = err_code {
        if EXPIRED_ERROR_CODES.iter().any(|known| *known == code.as_str()) {
            return Err(MisaApiError::Expired(
                "Phiên MISA hết hạn. Xác thực lại.".to_string(),
            ));
        }
    }

    let success = obj.get("Success").and_then(Value::as_bool);
    if success == Some(true) && err_code.is_none() && err_msg.is_none() {
        return Ok(obj.get("Data").cloned().unwrap_or(Value::Null));
    }

    if success == Some(false) || err_code.is_some() || err_msg.is_some() {
        let reason = match (err_code.as_deref(), err_msg.as_deref()) {
            (Some(c), Some(m)) if !c.is_empty() && !m.is_empty() => format!("{c}: {m}"),
            (_, Some(m)) if !m.is_empty() => m.to_string(),
            (Some(c), _) if !c.is_empty() => c.to_string(),
            _ => "MISA chưa xác nhận thành công. Kiểm tra mã, quyền và hạn mức.".to_string(),
        };
        return Err(MisaApiError::Refused(reason));
    }

    Err(if is_write {
        MisaApiError::UnknownOutcome(
            "MISA không trả về trạng thái xác nhận rõ ràng. Đối soát trước, không gửi lại."
                .to_string(),
        )
    } else {
        MisaApiError::Contract("MISA không phản hồi đúng hợp đồng v1.".to_string())
    })
}

/// Authenticate with MISA AMIS v1 (`POST /token`) and return a bounded access token.
pub async fn authenticate(creds: &MisaCredentials) -> Result<MisaToken, MisaApiError> {
    let body = json!({
        "access_code": creds.access_code,
        "org_company_code": creds.org_company_code,
    });
    let data = post_misa(creds, "token", &body, None, false).await?;

    // MISA AMIS v1 may return `Data` as a JSON object or as a JSON-encoded string.
    let parsed_data = match data {
        Value::Object(map) => Value::Object(map),
        Value::String(raw) => serde_json::from_str::<Value>(&raw).map_err(|_| {
            MisaApiError::Contract("Dữ liệu phiên MISA không đúng định dạng.".to_string())
        })?,
        _ => {
            return Err(MisaApiError::Contract(
                "MISA không trả về dữ liệu phiên hợp lệ.".to_string(),
            ));
        }
    };

    let token_val = parsed_data
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !is_valid_token(token_val) {
        return Err(MisaApiError::AuthRefused(
            "MISA không cấp access_token hợp lệ. Kiểm tra ClientID, mã công ty và mã kết nối."
                .to_string(),
        ));
    }

    let now = Utc::now();
    let max_until = now + ChronoDuration::seconds(MAX_TOKEN_TTL_SECONDS);
    let expires_at = match non_empty_str(parsed_data.get("expired_time")) {
        Some(raw_exp) => {
            let parsed = parse_misa_expiry(raw_exp).ok_or_else(|| {
                MisaApiError::Expired("Không đọc được thời hạn phiên từ MISA.".to_string())
            })?;
            if parsed <= now {
                return Err(MisaApiError::Expired(
                    "Phiên MISA trả về đã hết hạn.".to_string(),
                ));
            }
            parsed.min(max_until)
        }
        None => max_until,
    };

    Ok(MisaToken {
        value: token_val.to_string(),
        expires_at,
    })
}

/// Fetch MISA inventory items (`POST /get_dictionary`, `data_type = 2`) to map
/// `product_code` -> `inventory_item_id`.
pub async fn fetch_inventory_item_map(
    creds: &MisaCredentials,
    token: &str,
) -> Result<HashMap<String, String>, MisaApiError> {
    let mut map = HashMap::new();
    for page in 0..DICTIONARY_MAX_PAGES {
        let skip = page * DICTIONARY_PAGE_SIZE;
        let body = json!({
            "data_type": 2,
            "skip": skip,
            "take": DICTIONARY_PAGE_SIZE,
            "last_sync_time": Value::Null,
            "branch_id": creds.branch_id,
        });
        let data = post_misa(creds, "get_dictionary", &body, Some(token), false).await?;
        let rows = match data {
            Value::Array(arr) => arr,
            Value::String(raw) => serde_json::from_str::<Vec<Value>>(&raw).unwrap_or_default(),
            Value::Null => Vec::new(),
            _ => Vec::new(),
        };
        let count = rows.len();
        for row in rows {
            let inactive = row
                .get("inactive")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if inactive {
                continue;
            }
            let item_id = non_empty_str(row.get("inventory_item_id"));
            let item_code = non_empty_str(row.get("inventory_item_code"));
            if let (Some(id), Some(code)) = (item_id, item_code) {
                map.entry(code.to_ascii_uppercase())
                    .or_insert_with(|| id.to_string());
            }
        }
        if count < DICTIONARY_PAGE_SIZE {
            break;
        }
    }
    Ok(map)
}

/// Submit one sales voucher to MISA AMIS v1 (`POST /save`).
///
/// Returns MISA's voucher number (`misa_ref_no`) when accepted. Any transport/timeout/5xx/unreadable
/// error returns `MisaApiError::UnknownOutcome` so callers NEVER blindly re-submit.
pub async fn save_voucher(
    creds: &MisaCredentials,
    token: &str,
    req: &SaveVoucherRequest<'_>,
) -> Result<String, MisaApiError> {
    let details: Vec<Value> = req
        .lines
        .iter()
        .map(|line| {
            json!({
                "inventory_item_id": line.inventory_item_id,
                "inventory_item_code": line.product_code,
                "inventory_item_name": line.name,
                "unit_name": line.unit,
                "stock_id": creds.stock_id,
                "quantity": line.quantity,
                "unit_price": line.unit_price_vnd,
                "amount": line.amount_vnd,
            })
        })
        .collect();

    let payload = json!({
        "app_id": creds.client_id,
        "org_company_code": creds.org_company_code,
        "voucher": [
            {
                "voucher_type": 13,
                "org_refid": req.voucher_id.to_string(),
                "org_refno": req.ref_no,
                "refdate": req.order_date,
                "posted_date": req.order_date,
                "account_object_code": req.customer_code,
                "account_object_name": req.customer_name,
                "branch_id": creds.branch_id,
                "total_sale_amount": req.total_vnd,
                "total_amount": req.total_vnd,
                "detail": details,
            }
        ]
    });

    let data = post_misa(creds, "save", &payload, Some(token), true).await?;
    let misa_ref_no = extract_misa_ref_no(&data).unwrap_or_else(|| req.ref_no.to_string());
    Ok(misa_ref_no)
}

fn extract_misa_ref_no(data: &Value) -> Option<String> {
    extract_misa_ref_no_depth(data, 0)
}

fn extract_misa_ref_no_depth(data: &Value, depth: u8) -> Option<String> {
    if depth > 3 {
        return None;
    }
    match data {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            if trimmed.starts_with('{') || trimmed.starts_with('[') {
                if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
                    return extract_misa_ref_no_depth(&parsed, depth + 1);
                }
            }
            let clean = sanitize_message(trimmed);
            (!clean.is_empty()).then_some(clean)
        }
        Value::Object(map) => ["misa_ref_no", "refno", "inv_no", "org_refno", "voucher_no"]
            .into_iter()
            .find_map(|key| non_empty_str(map.get(key)))
            .map(sanitize_message)
            .filter(|s| !s.is_empty()),
        Value::Array(arr) => arr
            .first()
            .and_then(|first| extract_misa_ref_no_depth(first, depth + 1)),
        _ => None,
    }
}
