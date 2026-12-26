use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hub_proto::{HubError, HubResult, Photo};
use reqwest::multipart::{Form, Part};
use reqwest::redirect::Policy;
use reqwest::Url;
use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::normalize::detect_any_image_mime;
use crate::window::TIKTOK_MAX_IMAGE_BYTES;

pub const TIKTOK_API_BASE: &str = "https://business-api.tiktok.com/open_api/v1.3";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const RATE_LIMIT_PER_SEC: usize = 10;
const MAX_PHOTO_REDIRECTS: usize = 4;

pub enum ApiCallError {
    Rejected(HubError),
    Uncertain(HubError),
}

impl From<ApiCallError> for HubError {
    fn from(value: ApiCallError) -> Self {
        match value {
            ApiCallError::Rejected(err) | ApiCallError::Uncertain(err) => err,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RefreshedToken {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: i64,
}

#[derive(Debug, Clone)]
pub struct ConversationListPage {
    pub conversations: Vec<Value>,
    pub has_more: bool,
    pub cursor: i64,
}

#[derive(Clone)]
pub struct TikTokClient {
    http: reqwest::Client,
    rate_window: Arc<Mutex<VecDeque<Instant>>>,
}

impl TikTokClient {
    pub fn new() -> anyhow::Result<Self> {
        // reqwest honors HTTPS_PROXY / HTTP_PROXY / NO_PROXY from env by default.
        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .redirect(Policy::none())
            .build()?;
        Ok(Self {
            http,
            rate_window: Arc::new(Mutex::new(VecDeque::with_capacity(RATE_LIMIT_PER_SEC))),
        })
    }

    async fn wait_rate_slot(&self) {
        loop {
            let sleep_for = {
                let mut window = self.rate_window.lock().await;
                let now = Instant::now();
                while let Some(&front) = window.front() {
                    if now.duration_since(front) >= Duration::from_secs(1) {
                        window.pop_front();
                    } else {
                        break;
                    }
                }
                if window.len() < RATE_LIMIT_PER_SEC {
                    window.push_back(now);
                    return;
                }
                let oldest = window.front().copied().unwrap_or(now);
                Duration::from_secs(1).saturating_sub(now.duration_since(oldest))
            };
            tokio::time::sleep(sleep_for.max(Duration::from_millis(10))).await;
        }
    }

    async fn parse_tiktok_response(
        &self,
        res: reqwest::Response,
    ) -> Result<Value, ApiCallError> {
        let status = res.status();
        let status_code = status.as_u16();
        let body_bytes = res.bytes().await.map_err(|err| {
            tracing::warn!(%err, "failed to read TikTok HTTP response body");
            ApiCallError::Uncertain(HubError::unavailable(
                "Không đọc được phản hồi từ máy chủ TikTok.",
            ))
        })?;

        if status.is_server_error() || status.is_redirection() {
            return Err(ApiCallError::Uncertain(HubError::unavailable(format!(
                "Máy chủ TikTok tạm thời không sẵn sàng (HTTP {status_code})."
            ))));
        }

        let parsed: Value = serde_json::from_slice(&body_bytes).map_err(|err| {
            tracing::warn!(%err, status = status_code, "TikTok returned non-JSON body");
            if status.is_client_error() {
                ApiCallError::Rejected(map_tiktok_error(status_code as i64))
            } else {
                ApiCallError::Uncertain(HubError::unavailable(
                    "Phản hồi từ TikTok không đúng định dạng JSON.",
                ))
            }
        })?;

        let api_code = parsed
            .get("code")
            .and_then(Value::as_i64)
            .unwrap_or(if status.is_success() { 0 } else { status_code as i64 });

        if status.is_client_error() || api_code != 0 {
            return Err(ApiCallError::Rejected(map_tiktok_error(api_code)));
        }

        Ok(parsed.get("data").cloned().unwrap_or(Value::Null))
    }

    async fn get_json(
        &self,
        path: &str,
        token: Option<&str>,
        query: &[(&str, String)],
    ) -> Result<Value, ApiCallError> {
        self.wait_rate_slot().await;
        let url = format!("{TIKTOK_API_BASE}{path}");
        let mut req = self
            .http
            .get(url)
            .header(reqwest::header::ACCEPT, "application/json")
            .query(query);
        if let Some(tok) = token {
            req = req.header("Access-Token", tok);
        }
        let res = req.send().await.map_err(|err| {
            tracing::warn!(%err, path, "TikTok GET request failed");
            ApiCallError::Uncertain(HubError::unavailable(
                "Không kết nối được tới máy chủ TikTok.",
            ))
        })?;
        self.parse_tiktok_response(res).await
    }

    async fn post_json(
        &self,
        path: &str,
        token: Option<&str>,
        body: &Value,
    ) -> Result<Value, ApiCallError> {
        self.wait_rate_slot().await;
        let url = format!("{TIKTOK_API_BASE}{path}");
        let mut req = self
            .http
            .post(url)
            .header(reqwest::header::ACCEPT, "application/json")
            .json(body);
        if let Some(tok) = token {
            req = req.header("Access-Token", tok);
        }
        let res = req.send().await.map_err(|err| {
            tracing::warn!(%err, path, "TikTok POST request failed");
            ApiCallError::Uncertain(HubError::unavailable(
                "Không kết nối được tới máy chủ TikTok.",
            ))
        })?;
        self.parse_tiktok_response(res).await
    }

    pub async fn refresh_access_token(
        &self,
        app_id: &str,
        app_secret: &str,
        refresh_token: &str,
    ) -> HubResult<RefreshedToken> {
        let body = json!({
            "client_id": app_id,
            "client_secret": app_secret,
            "grant_type": "refresh_token",
            "refresh_token": refresh_token,
        });
        let data = self
            .post_json("/tt_user/oauth2/refresh_token/", None, &body)
            .await?;

        let access_token = data
            .get("access_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                HubError::new(
                    401,
                    "TOKEN",
                    "Không làm mới được Access Token TikTok. Vui lòng kết nối lại tài khoản.",
                )
            })?
            .to_string();

        let next_refresh = data
            .get("refresh_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| Some(refresh_token.to_string()));

        let expires_in_s = data
            .get("expires_in")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
            })
            .filter(|&s| s > 0)
            .unwrap_or(86_400);

        let expires_at = hub_proto::now_ms().saturating_add(expires_in_s.saturating_mul(1_000));

        Ok(RefreshedToken {
            access_token,
            refresh_token: next_refresh,
            expires_at,
        })
    }

    pub async fn list_conversations(
        &self,
        token: &str,
        business_id: &str,
        conversation_type: &str,
        cursor: i64,
        limit: i64,
    ) -> HubResult<ConversationListPage> {
        let clamped_limit = limit.clamp(1, 100);
        let safe_cursor = cursor.max(0);
        let query = [
            ("business_id", business_id.to_string()),
            ("conversation_type", conversation_type.to_string()),
            ("cursor", safe_cursor.to_string()),
            ("limit", clamped_limit.to_string()),
        ];
        let data = self
            .get_json("/business/message/conversation/list/", Some(token), &query)
            .await?;

        let conversations = data
            .get("conversations")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let has_more = data
            .get("has_more")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let next_cursor = data
            .get("cursor")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
            })
            .unwrap_or(safe_cursor);

        Ok(ConversationListPage {
            conversations,
            has_more,
            cursor: next_cursor,
        })
    }

    pub async fn list_messages(
        &self,
        token: &str,
        business_id: &str,
        conversation_id: &str,
    ) -> HubResult<Vec<Value>> {
        let query = [
            ("business_id", business_id.to_string()),
            ("conversation_id", conversation_id.to_string()),
        ];
        let data = self
            .get_json("/business/message/content/list/", Some(token), &query)
            .await?;

        Ok(data
            .get("messages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    pub async fn send_message(
        &self,
        token: &str,
        payload: &Value,
    ) -> Result<Option<String>, ApiCallError> {
        let data = self
            .post_json("/business/message/send/", Some(token), payload)
            .await?;

        let message_id = data
            .get("message")
            .and_then(|m| m.get("message_id"))
            .or_else(|| data.get("message_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        Ok(message_id)
    }

    pub async fn upload_image(
        &self,
        token: &str,
        business_id: &str,
        mime: &str,
        filename: &str,
        bytes: Vec<u8>,
    ) -> HubResult<String> {
        self.wait_rate_slot().await;
        let file_part = Part::bytes(bytes)
            .file_name(filename.to_string())
            .mime_str(mime)
            .map_err(|_| HubError::invalid("Định dạng MIME ảnh không hợp lệ."))?;

        let form = Form::new()
            .text("business_id", business_id.to_string())
            .text("media_type", "IMAGE")
            .part("file", file_part);

        let url = format!("{TIKTOK_API_BASE}/business/message/media/upload/");
        let res = self
            .http
            .post(url)
            .header(reqwest::header::ACCEPT, "application/json")
            .header("Access-Token", token)
            .multipart(form)
            .send()
            .await
            .map_err(|err| {
                tracing::warn!(%err, "TikTok image upload failed");
                HubError::unavailable("Không tải được ảnh lên máy chủ TikTok.")
            })?;

        let data = self.parse_tiktok_response(res).await?;
        data.get("media_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or_else(|| {
                HubError::new(
                    502,
                    "TIKTOK_UPLOAD",
                    "TikTok không trả về media_id sau khi tải ảnh lên.",
                )
            })
    }

    pub async fn subscribe_webhook(
        &self,
        app_id: &str,
        app_secret: &str,
        callback_url: &str,
    ) -> HubResult<Value> {
        let query = [
            ("app_id", app_id.to_string()),
            ("secret", app_secret.to_string()),
            ("event_type", "DIRECT_MESSAGE".to_string()),
        ];
        let existing = self
            .get_json("/business/webhook/list/", None, &query)
            .await?;
        let prior = existing
            .get("callback_url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        if let Some(current) = prior {
            if current != callback_url {
                return Err(HubError::conflict(
                    "OTHER_WEBHOOK",
                    "Ứng dụng TikTok đang gắn webhook khác. Kiểm tra trên TikTok trước khi đổi.",
                ));
            }
            return Ok(json!({ "ok": true, "callbackUrl": current }));
        }

        let body = json!({
            "app_id": app_id,
            "secret": app_secret,
            "event_type": "DIRECT_MESSAGE",
            "callback_url": callback_url,
        });
        self.post_json("/business/webhook/update/", None, &body)
            .await?;

        let verified = self
            .get_json("/business/webhook/list/", None, &query)
            .await?;
        let actual = verified
            .get("callback_url")
            .and_then(Value::as_str)
            .map(str::trim);
        if actual != Some(callback_url) {
            return Err(HubError::new(
                502,
                "WEBHOOK_VERIFY",
                "Chưa xác minh được cấu hình webhook trên TikTok.",
            ));
        }
        Ok(json!({ "ok": true, "callbackUrl": callback_url }))
    }

    pub async fn fetch_cdn_photo(&self, raw_url: &str) -> HubResult<Photo> {
        let mut current = Url::parse(raw_url)
            .map_err(|_| HubError::invalid("Địa chỉ ảnh TikTok không hợp lệ."))?;

        for _ in 0..MAX_PHOTO_REDIRECTS {
            if !is_allowed_tiktok_cdn(&current) {
                return Err(HubError::new(
                    403,
                    "CDN",
                    "Máy chủ ảnh TikTok không nằm trong danh sách được phép.",
                ));
            }
            let res = self
                .http
                .get(current.clone())
                .header(
                    reqwest::header::ACCEPT,
                    "image/jpeg,image/png,image/webp,image/gif",
                )
                .send()
                .await
                .map_err(|err| {
                    tracing::warn!(%err, "failed to download TikTok CDN photo");
                    HubError::unavailable("Không tải được ảnh từ máy chủ TikTok.")
                })?;

            if res.status().is_redirection() {
                let loc = res
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| HubError::not_found("Ảnh TikTok không còn khả dụng."))?;
                current = current
                    .join(loc)
                    .map_err(|_| HubError::new(403, "CDN", "Chuyển hướng ảnh không hợp lệ."))?;
                continue;
            }

            if !res.status().is_success() {
                return Err(HubError::not_found("Ảnh không tồn tại hoặc đã hết hạn."));
            }

            let bytes = res.bytes().await.map_err(|_| {
                HubError::unavailable("Không đọc được dữ liệu ảnh từ máy chủ TikTok.")
            })?;
            if bytes.is_empty() || bytes.len() > TIKTOK_MAX_IMAGE_BYTES * 2 {
                return Err(HubError::new(
                    422,
                    "FORMAT",
                    "Kích thước ảnh tải về không hợp lệ.",
                ));
            }
            let mime = detect_any_image_mime(&bytes).ok_or_else(|| {
                HubError::new(422, "FORMAT", "Ảnh không hợp lệ hoặc đã hết hạn.")
            })?;
            return Ok(Photo {
                mime: mime.to_string(),
                bytes: bytes.to_vec(),
            });
        }

        Err(HubError::new(
            422,
            "REDIRECT_LIMIT",
            "Ảnh chuyển hướng quá số lần cho phép.",
        ))
    }
}

fn is_allowed_tiktok_cdn(url: &Url) -> bool {
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() || url.port().is_some() {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let lower = host.to_ascii_lowercase();
    let host_ok = lower.ends_with(".tiktokcdn.com")
        || lower.ends_with(".tiktokcdn-us.com")
        || lower.ends_with(".tiktokcdn-eu.com")
        || lower.ends_with(".tiktokv.com");
    if !host_ok {
        return false;
    }
    !url.query_pairs().any(|(k, _)| {
        k.eq_ignore_ascii_case("access_token")
            || k.eq_ignore_ascii_case("page_access_token")
            || k.eq_ignore_ascii_case("authorization")
    })
}

fn map_tiktok_error(code: i64) -> HubError {
    match code {
        401 | 40104 | 40105 | 40001 => HubError::new(
            401,
            "TOKEN",
            "Access Token TikTok không hợp lệ hoặc đã hết hạn. Vui lòng kết nối lại tài khoản.",
        ),
        429 | 40100 | 40102 => HubError::new(
            429,
            "RATE_LIMIT",
            "Đã chạm giới hạn gọi API TikTok. Vui lòng thử lại sau.",
        )
        .with_retry(Some(5.0)),
        40002 | 40064 | 40065 | 40066 => HubError::refused(
            "Không đủ điều kiện gửi tin nhắn trên TikTok (kiểm tra cửa sổ 48 giờ, quyền ảnh và trạng thái hội thoại).",
        ),
        _ => HubError::new(
            422,
            "TIKTOK_API",
            format!(
                "TikTok từ chối yêu cầu (mã {code}). Kiểm tra cấu hình ứng dụng, tài khoản và quyền nhắn tin."
            ),
        ),
    }
}
