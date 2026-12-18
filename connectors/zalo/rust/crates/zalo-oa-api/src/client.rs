//! Zalo Official Account OpenAPI v2.0 / v3.0 HTTP client and safe media downloader.

use std::future::Future;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use rand::RngCore;
use reqwest::header::{HeaderValue, CONTENT_TYPE, LOCATION};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use url::{Host, Url};

use crate::token::{OaApiError, OaTokenManager};

pub const DEFAULT_OA_API_BASE: &str = "https://openapi.zalo.me";
pub const OA_MAX_TEXT_CHARS: usize = 2000;

const DEFAULT_API_TIMEOUT_SECS: u64 = 30;
const UPLOAD_TIMEOUT_SECS: u64 = 60;
const MEDIA_TIMEOUT_SECS: u64 = 30;
const MAX_MEDIA_REDIRECTS: usize = 3;

const ALLOWED_MEDIA_DOMAINS: &[&str] = &["zdn.vn", "zadn.vn", "zalo.me", "zaloapp.com"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OaProfile {
    pub oa_id: String,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct ZaloOaClient {
    tokens: Arc<OaTokenManager>,
    api_base: String,
    http: reqwest::Client,
    media_http: reqwest::Client,
}

impl ZaloOaClient {
    pub fn new(tokens: Arc<OaTokenManager>, api_base: Option<String>) -> Result<Self, OaApiError> {
        let resolved_base = match api_base {
            Some(raw) if !raw.trim().is_empty() => {
                let trimmed = raw.trim().trim_end_matches('/');
                let parsed = Url::parse(trimmed)
                    .map_err(|err| OaApiError::Invalid(format!("invalid api_base URL: {err}")))?;
                if parsed.scheme() != "https" && parsed.scheme() != "http" {
                    return Err(OaApiError::Invalid(format!(
                        "unsupported api_base scheme: {}",
                        parsed.scheme()
                    )));
                }
                trimmed.to_string()
            }
            _ => DEFAULT_OA_API_BASE.to_string(),
        };

        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(DEFAULT_API_TIMEOUT_SECS))
            .build()
            .map_err(|err| {
                OaApiError::Transport(format!(
                    "failed to build OA HTTP client: {}",
                    classify_reqwest_error(&err)
                ))
            })?;

        let media_http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(MEDIA_TIMEOUT_SECS))
            .build()
            .map_err(|err| {
                OaApiError::Transport(format!(
                    "failed to build OA media HTTP client: {}",
                    classify_reqwest_error(&err)
                ))
            })?;

        Ok(Self {
            tokens,
            api_base: resolved_base,
            http,
            media_http,
        })
    }

    pub fn tokens(&self) -> &Arc<OaTokenManager> {
        &self.tokens
    }

    /// Fetches the Official Account profile (`GET /v2.0/oa/getoa`).
    pub async fn get_oa_info(&self) -> Result<OaProfile, OaApiError> {
        let url = format!("{}/v2.0/oa/getoa", self.api_base);
        let data = self
            .call_with_token_retry(|token| {
                let url = url.clone();
                async move { self.get_json(&url, &token).await }
            })
            .await?;

        let oa_id = extract_non_empty_str(data.get("oa_id")).ok_or_else(|| OaApiError::Api {
            code: None,
            http_status: 200,
            message: "missing data.oa_id in /v2.0/oa/getoa response".to_string(),
            retryable: false,
        })?;
        let name = extract_non_empty_str(data.get("name")).unwrap_or_default();

        Ok(OaProfile { oa_id, name })
    }

    /// Sends a Customer Service text message (`POST /v3.0/oa/message/cs`).
    pub async fn send_cs_text(
        &self,
        recipient_user_id: &str,
        text: &str,
        quote_message_id: Option<&str>,
    ) -> Result<String, OaApiError> {
        let recipient_id = recipient_user_id.trim();
        if recipient_id.is_empty() {
            return Err(OaApiError::Invalid(
                "recipient_user_id must not be empty".to_string(),
            ));
        }
        if text.trim().is_empty() {
            return Err(OaApiError::Invalid("text must not be empty".to_string()));
        }

        let mut message = Map::new();
        message.insert("text".to_string(), Value::String(text.to_string()));
        if let Some(quote_id) = quote_message_id.map(str::trim).filter(|s| !s.is_empty()) {
            message.insert(
                "quote_message_id".to_string(),
                Value::String(quote_id.to_string()),
            );
        }

        let payload = json!({
            "recipient": { "user_id": recipient_id },
            "message": Value::Object(message),
        });
        let url = format!("{}/v3.0/oa/message/cs", self.api_base);

        let data = self
            .call_with_token_retry(|token| {
                let url = url.clone();
                let payload = payload.clone();
                async move { self.post_json(&url, &token, &payload).await }
            })
            .await?;

        Ok(extract_message_id(&data))
    }

    /// Uploads a generic file via RFC 7578 multipart/form-data (`POST /v2.0/oa/upload/file`).
    /// Returns `data.token`.
    pub async fn upload_file(
        &self,
        filename: &str,
        mime_type: &str,
        bytes: &[u8],
    ) -> Result<String, OaApiError> {
        if bytes.is_empty() {
            return Err(OaApiError::Invalid(
                "upload_file bytes must not be empty".to_string(),
            ));
        }

        let safe_name = sanitize_multipart_filename(filename, "file.bin");
        let safe_mime = sanitize_mime_type(mime_type, "application/octet-stream");
        let data = self
            .upload_multipart("/v2.0/oa/upload/file", &safe_name, &safe_mime, bytes)
            .await?;

        extract_non_empty_str(data.get("token")).ok_or_else(|| OaApiError::Api {
            code: None,
            http_status: 200,
            message: "missing data.token in /v2.0/oa/upload/file response".to_string(),
            retryable: false,
        })
    }

    /// Uploads an image via RFC 7578 multipart/form-data (`POST /v2.0/oa/upload/image`).
    /// Returns `data.attachment_id`.
    pub async fn upload_image(
        &self,
        filename: &str,
        mime_type: &str,
        bytes: &[u8],
    ) -> Result<String, OaApiError> {
        if bytes.is_empty() {
            return Err(OaApiError::Invalid(
                "upload_image bytes must not be empty".to_string(),
            ));
        }

        let safe_name = sanitize_multipart_filename(filename, "image.jpg");
        let safe_mime = sanitize_mime_type(mime_type, "image/jpeg");
        let data = self
            .upload_multipart("/v2.0/oa/upload/image", &safe_name, &safe_mime, bytes)
            .await?;

        extract_non_empty_str(data.get("attachment_id")).ok_or_else(|| OaApiError::Api {
            code: None,
            http_status: 200,
            message: "missing data.attachment_id in /v2.0/oa/upload/image response".to_string(),
            retryable: false,
        })
    }

    /// Sends a Customer Service file attachment message (`POST /v3.0/oa/message/cs`).
    pub async fn send_cs_file(
        &self,
        recipient_user_id: &str,
        file_token: &str,
    ) -> Result<String, OaApiError> {
        let recipient_id = recipient_user_id.trim();
        if recipient_id.is_empty() {
            return Err(OaApiError::Invalid(
                "recipient_user_id must not be empty".to_string(),
            ));
        }
        let token = file_token.trim();
        if token.is_empty() {
            return Err(OaApiError::Invalid(
                "file_token must not be empty".to_string(),
            ));
        }

        let payload = json!({
            "recipient": { "user_id": recipient_id },
            "message": {
                "attachment": {
                    "type": "file",
                    "payload": {
                        "token": token,
                    }
                }
            }
        });
        let url = format!("{}/v3.0/oa/message/cs", self.api_base);

        let data = self
            .call_with_token_retry(|access_token| {
                let url = url.clone();
                let payload = payload.clone();
                async move { self.post_json(&url, &access_token, &payload).await }
            })
            .await?;

        Ok(extract_message_id(&data))
    }

    /// Sends a Customer Service image media template message (`POST /v3.0/oa/message/cs`).
    pub async fn send_cs_image(
        &self,
        recipient_user_id: &str,
        attachment_id: &str,
        text: Option<&str>,
    ) -> Result<String, OaApiError> {
        let recipient_id = recipient_user_id.trim();
        if recipient_id.is_empty() {
            return Err(OaApiError::Invalid(
                "recipient_user_id must not be empty".to_string(),
            ));
        }
        let att_id = attachment_id.trim();
        if att_id.is_empty() {
            return Err(OaApiError::Invalid(
                "attachment_id must not be empty".to_string(),
            ));
        }

        let mut message = Map::new();
        if let Some(caption) = text.map(str::trim).filter(|s| !s.is_empty()) {
            message.insert("text".to_string(), Value::String(caption.to_string()));
        }
        message.insert(
            "attachment".to_string(),
            json!({
                "type": "template",
                "payload": {
                    "template_type": "media",
                    "elements": [
                        {
                            "media_type": "image",
                            "attachment_id": att_id,
                        }
                    ]
                }
            }),
        );

        let payload = json!({
            "recipient": { "user_id": recipient_id },
            "message": Value::Object(message),
        });
        let url = format!("{}/v3.0/oa/message/cs", self.api_base);

        let data = self
            .call_with_token_retry(|access_token| {
                let url = url.clone();
                let payload = payload.clone();
                async move { self.post_json(&url, &access_token, &payload).await }
            })
            .await?;

        Ok(extract_message_id(&data))
    }

    /// Downloads media from a validated Zalo CDN HTTPS URL with SSRF protection,
    /// manual redirect validation (up to 3 hops), and streaming size enforcement.
    pub async fn download_media_url(
        &self,
        raw_url: &str,
        max_bytes: usize,
    ) -> Result<(Vec<u8>, String), OaApiError> {
        if max_bytes == 0 {
            return Err(OaApiError::Invalid(
                "max_bytes must be greater than 0".to_string(),
            ));
        }

        let mut current_url = validate_media_url(raw_url)?;
        let mut redirects_followed = 0usize;

        let mut resp = loop {
            let resp = self
                .media_http
                .get(current_url.as_str())
                .send()
                .await
                .map_err(|err| {
                    OaApiError::Transport(format!(
                        "failed to download media: {}",
                        classify_reqwest_error(&err)
                    ))
                })?;

            if resp.status().is_redirection() {
                if redirects_followed >= MAX_MEDIA_REDIRECTS {
                    return Err(OaApiError::Invalid(format!(
                        "media download exceeded maximum redirects ({MAX_MEDIA_REDIRECTS})"
                    )));
                }

                let location = resp
                    .headers()
                    .get(LOCATION)
                    .and_then(|val| val.to_str().ok())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        OaApiError::Invalid(
                            "media redirect response missing valid Location header".to_string(),
                        )
                    })?;

                if location.contains('@') {
                    return Err(OaApiError::Invalid(
                        "media redirect Location must not contain '@'".to_string(),
                    ));
                }

                let next_url = current_url.join(location).map_err(|err| {
                    OaApiError::Invalid(format!("invalid media redirect URL: {err}"))
                })?;
                current_url = validate_media_url(next_url.as_str())?;
                redirects_followed += 1;
                continue;
            }

            break resp;
        };

        let status = resp.status();
        if !status.is_success() {
            let http_status = status.as_u16();
            return Err(OaApiError::Api {
                code: None,
                http_status,
                message: format!("media download failed with HTTP {http_status}"),
                retryable: http_status == 429 || http_status >= 500,
            });
        }

        if let Some(content_len) = resp.content_length() {
            if content_len > max_bytes as u64 {
                return Err(OaApiError::Invalid(format!(
                    "media Content-Length ({content_len} bytes) exceeds limit ({max_bytes} bytes)"
                )));
            }
        }

        let content_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|val| val.to_str().ok())
            .map(|s| s.split(';').next().unwrap_or(s).trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "application/octet-stream".to_string());

        let initial_cap = resp
            .content_length()
            .map(|len| (len as usize).min(max_bytes).min(64 * 1024))
            .unwrap_or(0);
        let mut bytes = Vec::with_capacity(initial_cap);

        while let Some(chunk) = resp.chunk().await.map_err(|err| {
            OaApiError::Transport(format!(
                "failed while streaming media body: {}",
                classify_reqwest_error(&err)
            ))
        })? {
            if bytes.len().saturating_add(chunk.len()) > max_bytes {
                return Err(OaApiError::Invalid(format!(
                    "media download exceeded maximum size ({max_bytes} bytes)"
                )));
            }
            bytes.extend_from_slice(&chunk);
        }

        Ok((bytes, content_type))
    }

    async fn call_with_token_retry<T, F, Fut>(&self, mut f: F) -> Result<T, OaApiError>
    where
        F: FnMut(String) -> Fut,
        Fut: Future<Output = Result<T, OaApiError>>,
    {
        let token = self.tokens.valid_access_token().await?;
        match f(token.clone()).await {
            Ok(value) => Ok(value),
            Err(err) if err.is_token_expired() => {
                tracing::debug!(
                    error = %err,
                    "zalo oa access token expired; refreshing and retrying once"
                );
                let fresh_token = self.tokens.force_refresh(&token).await?;
                f(fresh_token).await
            }
            Err(err) => Err(err),
        }
    }

    async fn get_json(&self, url: &str, access_token: &str) -> Result<Value, OaApiError> {
        let token_header = build_token_header(access_token)?;
        let resp = self
            .http
            .get(url)
            .header("access_token", token_header)
            .send()
            .await
            .map_err(|err| {
                OaApiError::Transport(format!(
                    "OA GET request failed: {}",
                    classify_reqwest_error(&err)
                ))
            })?;

        parse_oa_api_response(resp).await
    }

    async fn post_json(
        &self,
        url: &str,
        access_token: &str,
        payload: &Value,
    ) -> Result<Value, OaApiError> {
        let token_header = build_token_header(access_token)?;
        let resp = self
            .http
            .post(url)
            .header("access_token", token_header)
            .json(payload)
            .send()
            .await
            .map_err(|err| {
                OaApiError::Transport(format!(
                    "OA POST request failed: {}",
                    classify_reqwest_error(&err)
                ))
            })?;

        parse_oa_api_response(resp).await
    }

    async fn upload_multipart(
        &self,
        path: &str,
        safe_filename: &str,
        safe_mime: &str,
        bytes: &[u8],
    ) -> Result<Value, OaApiError> {
        let url = format!("{}{}", self.api_base, path);
        let boundary = generate_boundary();
        let content_type = format!("multipart/form-data; boundary={boundary}");
        let body = build_multipart_file_body(&boundary, "file", safe_filename, safe_mime, bytes);

        self.call_with_token_retry(|access_token| {
            let url = url.clone();
            let content_type = content_type.clone();
            let body = body.clone();
            async move {
                self.post_multipart(&url, &access_token, &content_type, body)
                    .await
            }
        })
        .await
    }

    async fn post_multipart(
        &self,
        url: &str,
        access_token: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> Result<Value, OaApiError> {
        let token_header = build_token_header(access_token)?;
        let resp = self
            .http
            .post(url)
            .header("access_token", token_header)
            .header(CONTENT_TYPE, content_type)
            .timeout(Duration::from_secs(UPLOAD_TIMEOUT_SECS))
            .body(body)
            .send()
            .await
            .map_err(|err| {
                OaApiError::Transport(format!(
                    "OA multipart upload failed: {}",
                    classify_reqwest_error(&err)
                ))
            })?;

        parse_oa_api_response(resp).await
    }
}

fn build_token_header(access_token: &str) -> Result<HeaderValue, OaApiError> {
    let trimmed = access_token.trim();
    if trimmed.is_empty() {
        return Err(OaApiError::Invalid("access_token is empty".to_string()));
    }
    HeaderValue::from_str(trimmed)
        .map_err(|_| OaApiError::Invalid("access_token contains invalid header characters".to_string()))
}

async fn parse_oa_api_response(resp: reqwest::Response) -> Result<Value, OaApiError> {
    let status = resp.status();
    let http_status = status.as_u16();
    let raw_body = resp.text().await.map_err(|err| {
        OaApiError::Transport(format!(
            "failed to read OA API response body: {}",
            classify_reqwest_error(&err)
        ))
    })?;

    let payload: Value = serde_json::from_str(&raw_body).map_err(|_| OaApiError::Api {
        code: None,
        http_status,
        message: format!(
            "OA API returned non-JSON body (HTTP {http_status}): {}",
            truncate_chars(raw_body.trim(), 200)
        ),
        retryable: http_status == 429 || http_status >= 500,
    })?;

    let api_code = payload.get("error").and_then(value_as_i64);
    let is_ok = status.is_success() && matches!(api_code, None | Some(0));

    if !is_ok {
        let message = payload
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| payload.get("error_description").and_then(Value::as_str))
            .or_else(|| payload.get("error_name").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("Zalo OA API error (HTTP {http_status})"));
        let retryable = is_retryable_api_error(http_status, api_code);

        return Err(OaApiError::Api {
            code: api_code,
            http_status,
            message,
            retryable,
        });
    }

    Ok(payload.get("data").cloned().unwrap_or(Value::Null))
}

fn is_retryable_api_error(http_status: u16, code: Option<i64>) -> bool {
    if http_status == 429 || http_status >= 500 {
        return true;
    }
    matches!(code, Some(-32 | -225 | -226 | -14004 | -500 | -503))
}

fn generate_boundary() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    format!("----ZaloOaBoundary{}", hex::encode(bytes))
}

fn sanitize_multipart_filename(filename: &str, default_name: &str) -> String {
    let base = filename.rsplit(['/', '\\']).next().unwrap_or("").trim();
    let mut clean = String::with_capacity(base.len());
    for ch in base.chars() {
        if ch.is_control() || matches!(ch, '"' | '\\' | ';' | '/' | '\r' | '\n') {
            clean.push('_');
        } else {
            clean.push(ch);
        }
    }
    let trimmed = clean.trim_matches(['.', ' ']);
    if trimmed.is_empty() {
        default_name.to_string()
    } else {
        truncate_chars(trimmed, 180).to_string()
    }
}

fn sanitize_mime_type(mime_type: &str, default_mime: &str) -> String {
    let trimmed = mime_type.trim();
    if trimmed.is_empty()
        || trimmed
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '\r' | '\n'))
    {
        default_mime.to_string()
    } else {
        trimmed.to_string()
    }
}

fn build_multipart_file_body(
    boundary: &str,
    field_name: &str,
    filename: &str,
    mime_type: &str,
    bytes: &[u8],
) -> Vec<u8> {
    let mut body = Vec::with_capacity(bytes.len().saturating_add(256));
    body.extend_from_slice(b"--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"\r\n");
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"{field_name}\"; filename=\"{filename}\"\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(format!("Content-Type: {mime_type}\r\n\r\n").as_bytes());
    body.extend_from_slice(bytes);
    body.extend_from_slice(b"\r\n--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"--\r\n");
    body
}

fn validate_media_url(raw_url: &str) -> Result<Url, OaApiError> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err(OaApiError::Invalid("media URL must not be empty".to_string()));
    }
    if trimmed.contains('@') {
        return Err(OaApiError::Invalid(
            "media URL must not contain '@'".to_string(),
        ));
    }

    let parsed = Url::parse(trimmed)
        .map_err(|err| OaApiError::Invalid(format!("invalid media URL: {err}")))?;

    if parsed.scheme() != "https" {
        return Err(OaApiError::Invalid(format!(
            "media URL must use https scheme, got '{}'",
            parsed.scheme()
        )));
    }

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(OaApiError::Invalid(
            "media URL must not contain userinfo credentials".to_string(),
        ));
    }

    let host_domain = match parsed.host() {
        Some(Host::Domain(domain)) => domain.trim_end_matches('.').to_ascii_lowercase(),
        Some(Host::Ipv4(_)) | Some(Host::Ipv6(_)) => {
            return Err(OaApiError::Invalid(
                "media URL must not use a direct IP address".to_string(),
            ));
        }
        None => {
            return Err(OaApiError::Invalid(
                "media URL is missing a host".to_string(),
            ));
        }
    };

    if !is_allowed_media_host(&host_domain) {
        return Err(OaApiError::Invalid(format!(
            "media URL host '{host_domain}' is not allowed"
        )));
    }

    Ok(parsed)
}

fn is_allowed_media_host(host: &str) -> bool {
    if host.is_empty() || host.parse::<IpAddr>().is_ok() {
        return false;
    }

    ALLOWED_MEDIA_DOMAINS.iter().any(|allowed| {
        host == *allowed
            || (host.len() > allowed.len()
                && host.ends_with(allowed)
                && host.as_bytes()[host.len() - allowed.len() - 1] == b'.')
    })
}

fn extract_message_id(data: &Value) -> String {
    extract_non_empty_str(data.get("message_id"))
        .or_else(|| extract_non_empty_str(data.get("msg_id")))
        .unwrap_or_default()
}

fn extract_non_empty_str(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn value_as_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok())),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn classify_reqwest_error(err: &reqwest::Error) -> &'static str {
    if err.is_timeout() {
        "timeout"
    } else if err.is_connect() {
        "connect"
    } else if err.is_decode() {
        "decode"
    } else {
        "request"
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}
