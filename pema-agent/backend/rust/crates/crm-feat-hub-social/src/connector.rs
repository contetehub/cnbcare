//! Signed internal HTTP client from `pema-crm` to `hub-connectors` (`/internal/v1/*`).
//!
//! - Uses `reqwest::Client::builder().no_proxy()` so internal Docker DNS (`hub-connectors:8090`)
//!   bypasses `HTTP_PROXY` / `HTTPS_PROXY` (`egress:3128`).
//! - Never follows redirects.
//! - Signs every call with `crm_hub_types::sign_hub_internal` using `PEMA_HUB_INTERNAL_KEY`
//!   over the exact `path` + `?query` transmitted on the wire.
//! - Never maps upstream errors to HTTP 401 (maps to 422 / 502 / 404 / 409 / 413 / 429).

use std::sync::OnceLock;
use std::time::Duration;

use bytes::Bytes;
use chrono::Utc;
use crm_contracts::{ErrorCode, Settings};
use crm_hub_types::{
    sign_hub_internal, PemaHubAccount, PemaHubConfig, HUB_INTERNAL_SIG_HEADER,
    HUB_INTERNAL_TS_HEADER,
};
use reqwest::header::{HeaderValue, CONTENT_TYPE};
use reqwest::{Client, Method, StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{HubSocialError, SocialResult};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_JSON_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_PHOTO_RESPONSE_BYTES: usize = 10 * 1024 * 1024;
const MAX_ERROR_RESPONSE_BYTES: usize = 256 * 1024;
const MAX_ERROR_MESSAGE_CHARS: usize = 300;

const MISSING_KEY_MSG: &str = "Chưa cấu hình khóa nội bộ cho dịch vụ kênh chat.";
const UNREACHABLE_MSG: &str = "Không kết nối được dịch vụ kênh chat. Hãy thử lại sau ít phút.";
const UNREADABLE_MSG: &str = "Dịch vụ kênh chat trả lời không đọc được.";
const AUTH_REJECTED_MSG: &str = "Dịch vụ kênh chat từ chối xác thực nội bộ.";

/// Raw response of `GET /internal/v1/state` from `hub-connectors`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConnectorStateResp {
    pub reachable: Option<bool>,
    pub shipping_version: Option<i32>,
    pub accounts_count: Option<i32>,
    pub accounts: Vec<PemaHubAccount>,
    pub configs: Vec<PemaHubConfig>,
    pub public_url: Option<String>,
    pub error: Option<String>,
}

/// Request body for `POST /internal/v1/push-photo`, matching `hub-proto::PushPhotoReq`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorPushPhotoReq {
    pub account_key: String,
    pub thread_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub patient_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    pub mime: String,
    pub data_base64: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
}

/// Response body of `POST /internal/v1/push-photo`, matching `hub-proto::PushPhotoResp`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct ConnectorPushPhotoResp {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub status: String,
    #[serde(default, alias = "message_id")]
    pub message_id: Option<String>,
    #[serde(default, alias = "caption_message_id")]
    pub caption_message_id: Option<String>,
    #[serde(
        default,
        alias = "media_ref",
        alias = "photoId",
        alias = "photo_id"
    )]
    pub media_ref: Option<String>,
    #[serde(default, alias = "sent_bytes")]
    pub sent_bytes: usize,
    #[serde(default, alias = "caption_error")]
    pub caption_error: Option<String>,
}

/// Raw bytes and MIME type returned by `GET /internal/v1/photo` or `POST /internal/v1/rpc`.
pub struct RawUpstreamResponse {
    pub content_type: String,
    pub body: Bytes,
}

fn internal_http_client() -> SocialResult<&'static Client> {
    static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(CONNECT_TIMEOUT)
                .timeout(REQUEST_TIMEOUT)
                .build()
                .ok()
        })
        .as_ref()
        .ok_or_else(|| HubSocialError::bad_gateway(UNREACHABLE_MSG))
}

fn require_internal_key(settings: &Settings) -> SocialResult<&str> {
    settings
        .hub_internal_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .ok_or_else(|| HubSocialError::bad_gateway(MISSING_KEY_MSG))
}

fn build_internal_url(settings: &Settings, path_and_query: &str) -> SocialResult<(Url, String)> {
    let base = settings.hub_connector_internal_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(HubSocialError::bad_gateway(UNREACHABLE_MSG));
    }
    let full = format!("{base}{path_and_query}");
    let url = Url::parse(&full).map_err(|_| HubSocialError::bad_gateway(UNREACHABLE_MSG))?;
    // Derive the signed path+query from the parsed Url so it matches the exact HTTP request-target
    // sent on the wire (and seen by Axum's `OriginalUri::path_and_query()` on hub-connectors).
    let wire_path = match url.query() {
        Some(q) if !q.is_empty() => format!("{}?{q}", url.path()),
        _ => url.path().to_string(),
    };
    Ok((url, wire_path))
}

async fn read_limited(response: &mut reqwest::Response, limit: usize) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if buf.len().saturating_add(chunk.len()) > limit {
                    return None;
                }
                buf.extend_from_slice(&chunk);
            }
            Ok(None) => return Some(buf),
            Err(_) => return None,
        }
    }
}

fn extract_upstream_message(body: &[u8]) -> Option<String> {
    let parsed: Value = serde_json::from_slice(body).ok()?;
    let raw = parsed
        .get("error")
        .and_then(|e| {
            e.as_str()
                .or_else(|| e.get("message").and_then(Value::as_str))
        })
        .or_else(|| parsed.get("message").and_then(Value::as_str))?;
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.chars().take(MAX_ERROR_MESSAGE_CHARS).collect())
    }
}

fn map_upstream_error(status: StatusCode, body: &[u8]) -> HubSocialError {
    let msg = extract_upstream_message(body);
    match status {
        // NEVER return HTTP 401 for connector/platform errors: 401 is reserved for clinic session.
        StatusCode::UNAUTHORIZED => {
            HubSocialError::bad_gateway(msg.unwrap_or_else(|| AUTH_REJECTED_MSG.to_string()))
        }
        StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => HubSocialError::invalid(
            msg.unwrap_or_else(|| "Dịch vụ kênh chat từ chối yêu cầu.".to_string()),
        ),
        StatusCode::FORBIDDEN => HubSocialError::invalid(
            msg.unwrap_or_else(|| "Nền tảng kênh chat không cho phép thao tác này.".to_string()),
        ),
        StatusCode::NOT_FOUND => {
            HubSocialError::not_found(msg.unwrap_or_else(|| "Không tìm thấy dữ liệu kênh chat.".to_string()))
        }
        StatusCode::CONFLICT => HubSocialError::conflict(
            msg.unwrap_or_else(|| "Yêu cầu đang xung đột trạng thái trên kênh chat.".to_string()),
        ),
        StatusCode::PAYLOAD_TOO_LARGE => HubSocialError::with_status(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::PayloadTooLarge,
            msg.unwrap_or_else(|| "Nội dung gửi lên quá lớn.".to_string()),
        ),
        StatusCode::TOO_MANY_REQUESTS => HubSocialError::with_status(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            msg.unwrap_or_else(|| "Kênh chat đang giới hạn tần suất. Hãy thử lại sau ít phút.".to_string()),
        ),
        _ => HubSocialError::bad_gateway(msg.unwrap_or_else(|| UNREACHABLE_MSG.to_string())),
    }
}

async fn signed_request(
    settings: &Settings,
    method: Method,
    path_and_query: &str,
    body: Option<Vec<u8>>,
    max_response_bytes: usize,
) -> SocialResult<RawUpstreamResponse> {
    let key = require_internal_key(settings)?;
    let client = internal_http_client()?;
    let (url, wire_path) = build_internal_url(settings, path_and_query)?;
    let body_bytes = body.unwrap_or_default();

    let ts = Utc::now().timestamp();
    let sig = sign_hub_internal(key, ts, method.as_str(), &wire_path, &body_bytes);

    let mut req = client
        .request(method.clone(), url)
        .header(HUB_INTERNAL_TS_HEADER, ts.to_string())
        .header(HUB_INTERNAL_SIG_HEADER, sig);

    if !body_bytes.is_empty() || method == Method::POST {
        req = req
            .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
            .body(body_bytes);
    }

    let mut resp = req.send().await.map_err(|err| {
        tracing::warn!(
            path = %wire_path,
            timeout = err.is_timeout(),
            connect = err.is_connect(),
            "hub-connectors call failed"
        );
        HubSocialError::bad_gateway(UNREACHABLE_MSG)
    })?;

    let status = resp.status();
    let content_type = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json")
        .to_string();

    if !status.is_success() {
        let err_body = read_limited(&mut resp, MAX_ERROR_RESPONSE_BYTES)
            .await
            .unwrap_or_default();
        tracing::warn!(
            path = %wire_path,
            status = status.as_u16(),
            "hub-connectors answered non-2xx"
        );
        return Err(map_upstream_error(status, &err_body));
    }

    let raw = read_limited(&mut resp, max_response_bytes)
        .await
        .ok_or_else(|| HubSocialError::bad_gateway(UNREADABLE_MSG))?;

    Ok(RawUpstreamResponse {
        content_type,
        body: Bytes::from(raw),
    })
}

/// `GET {hub_connector_internal_url}/internal/v1/state`
pub async fn get_state(settings: &Settings) -> SocialResult<ConnectorStateResp> {
    let resp = signed_request(
        settings,
        Method::GET,
        "/internal/v1/state",
        None,
        MAX_JSON_RESPONSE_BYTES,
    )
    .await?;
    serde_json::from_slice(&resp.body).map_err(|_| HubSocialError::bad_gateway(UNREADABLE_MSG))
}

/// `POST {hub_connector_internal_url}/internal/v1/rpc` (raw JSON/PDF forwarder).
pub async fn post_rpc_raw(settings: &Settings, body_bytes: Vec<u8>) -> SocialResult<RawUpstreamResponse> {
    signed_request(
        settings,
        Method::POST,
        "/internal/v1/rpc",
        Some(body_bytes),
        MAX_JSON_RESPONSE_BYTES,
    )
    .await
}

/// `POST {hub_connector_internal_url}/internal/v1/rpc` returning parsed JSON.
pub async fn post_rpc_json(settings: &Settings, payload: &Value) -> SocialResult<Value> {
    let bytes = serde_json::to_vec(payload)
        .map_err(|_| HubSocialError::invalid("Không thể mã hóa yêu cầu kênh chat."))?;
    let resp = post_rpc_raw(settings, bytes).await?;
    serde_json::from_slice(&resp.body).map_err(|_| HubSocialError::bad_gateway(UNREADABLE_MSG))
}

/// `GET {hub_connector_internal_url}/internal/v1/photo?{raw_query}`
///
/// Signs the exact `/internal/v1/photo?{query}` path-and-query transmitted on the wire.
pub async fn get_photo_raw(settings: &Settings, raw_query: &str) -> SocialResult<RawUpstreamResponse> {
    let path_and_query = format!("/internal/v1/photo?{raw_query}");
    signed_request(
        settings,
        Method::GET,
        &path_and_query,
        None,
        MAX_PHOTO_RESPONSE_BYTES,
    )
    .await
}

/// `GET {hub_connector_internal_url}/internal/v1/photo?...` built from typed parameters
/// (used by `POST /hub/crm-book` when syncing chat photos into `clinic.media`).
pub async fn fetch_chat_photo(
    settings: &Settings,
    k: &str,
    id: &str,
    mid: &str,
    index: usize,
    photo_ref: &str,
) -> SocialResult<RawUpstreamResponse> {
    let query = {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        serializer
            .append_pair("k", k)
            .append_pair("id", id)
            .append_pair("mid", mid)
            .append_pair("index", &index.to_string())
            .append_pair("ref", photo_ref);
        serializer.finish()
    };
    get_photo_raw(settings, &query).await
}

/// `POST {hub_connector_internal_url}/internal/v1/push-photo`
pub async fn post_push_photo(
    settings: &Settings,
    req: &ConnectorPushPhotoReq,
) -> SocialResult<ConnectorPushPhotoResp> {
    let bytes = serde_json::to_vec(req)
        .map_err(|_| HubSocialError::invalid("Không thể mã hóa yêu cầu gửi ảnh."))?;
    let resp = signed_request(
        settings,
        Method::POST,
        "/internal/v1/push-photo",
        Some(bytes),
        MAX_JSON_RESPONSE_BYTES,
    )
    .await?;
    serde_json::from_slice(&resp.body).map_err(|_| HubSocialError::bad_gateway(UNREADABLE_MSG))
}
