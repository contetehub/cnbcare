//! Zalo Bot API HTTP client.
//!
//! Ported from `connectors/zalo/src/zalo_connector/bot/client.py` and `channel.py`.

use std::fmt;
use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;
use serde_json::{json, Map, Value};

use crate::types::{KetQuaGuiTin, ZaloBotUpdate};

pub const GOC_API_MAC_DINH: &str = "https://bot-api.zaloplatforms.com";

/// Code Zalo answers when long polling expires with no message (normal outcome, not an error).
pub const MA_LOI_HET_HAN_CHO: i64 = 408;

/// Default request timeout in milliseconds (matches `client.py`).
pub const TIMEOUT_MAC_DINH_MS: u64 = 15_000;

fn token_in_path_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)/bot\d+(?::|%3A|&#58;|&#x3a;)[A-Za-z0-9_%\-.]+")
            .expect("valid token path regex")
    })
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct LoiZaloBotApi {
    pub message: String,
    pub method: String,
    pub http_status: Option<u16>,
    pub ma_loi: Option<String>,
}

impl LoiZaloBotApi {
    pub fn new(
        message: impl Into<String>,
        method: impl Into<String>,
        http_status: Option<u16>,
        ma_loi: Option<String>,
    ) -> Self {
        Self {
            message: message.into(),
            method: method.into(),
            http_status,
            ma_loi,
        }
    }
}

/// Network errors, rate limits, and 5xx server errors are retryable; client refusals (4xx except 429) are not.
pub fn send_error_is_retryable(err: &LoiZaloBotApi) -> bool {
    match err.http_status {
        None => true,
        Some(status) => {
            status == 429
                || status >= 500
                || err.ma_loi.as_deref().map(str::trim) == Some("429")
        }
    }
}

#[derive(Clone)]
pub struct ZaloBotClient {
    token: String,
    goc_api: String,
    timeout_ms: u64,
    http: reqwest::Client,
}

impl fmt::Debug for ZaloBotClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ZaloBotClient")
            .field("token", &"<redacted>")
            .field("goc_api", &self.goc_api)
            .field("timeout_ms", &self.timeout_ms)
            .finish()
    }
}

impl ZaloBotClient {
    /// Creates a client with default API base URL, default 15s timeout, and a default
    /// `reqwest::Client::builder().build()` instance (respects `HTTPS_PROXY` / `HTTP_PROXY` env vars).
    pub fn new(token: impl Into<String>) -> Result<Self, LoiZaloBotApi> {
        Self::with_options(token, GOC_API_MAC_DINH, TIMEOUT_MAC_DINH_MS)
    }

    /// Creates a client with custom API base URL and timeout in milliseconds.
    pub fn with_options(
        token: impl Into<String>,
        goc_api: impl Into<String>,
        timeout_ms: u64,
    ) -> Result<Self, LoiZaloBotApi> {
        let http = reqwest::Client::builder().build().map_err(|err| {
            LoiZaloBotApi::new(
                format!("Không khởi tạo được HTTP client: {}", classify_reqwest_error(&err)),
                "init",
                None,
                None,
            )
        })?;
        Ok(Self::with_http_client(token, goc_api, timeout_ms, http))
    }

    /// Creates a client with a caller-supplied `reqwest::Client`.
    pub fn with_http_client(
        token: impl Into<String>,
        goc_api: impl Into<String>,
        timeout_ms: u64,
        http: reqwest::Client,
    ) -> Self {
        let goc_api = goc_api.into().trim_end_matches('/').to_string();
        Self {
            token: token.into(),
            goc_api,
            timeout_ms,
            http,
        }
    }

    /// Masks the bot token across 3 additive layers before any string enters an error message or log:
    /// 1. Literal full token replacement.
    /// 2. Shape regex `/bot<digits>(:|%3A|&#58;|&#x3a;)<secret>` (case-insensitive).
    /// 3. Secret suffix after `:` if longer than 8 characters.
    pub fn mask_token(&self, chu: &str) -> String {
        let thay = if !self.token.is_empty() {
            chu.replace(&self.token, "<token>")
        } else {
            chu.to_string()
        };
        let theo_hinh_dang = token_in_path_regex()
            .replace_all(&thay, "/bot<token>")
            .into_owned();
        let bi_mat = self.token.split(':').nth(1).unwrap_or("");
        if bi_mat.chars().count() > 8 {
            theo_hinh_dang.replace(bi_mat, "<token>")
        } else {
            theo_hinh_dang
        }
    }

    async fn goi(
        &self,
        method: &str,
        body: Option<Value>,
        han_rieng_ms: Option<u64>,
    ) -> Result<Value, LoiZaloBotApi> {
        // The token sits in the URL path (`/bot{token}/{method}`).
        // Never include `url` or `reqwest::Error::to_string()` in any error or log message.
        let url = format!("{}/bot{}/{}", self.goc_api, self.token, method);
        let timeout = Duration::from_millis(han_rieng_ms.unwrap_or(self.timeout_ms));
        let payload = body.unwrap_or_else(|| json!({}));

        let res = self
            .http
            .post(&url)
            .json(&payload)
            .timeout(timeout)
            .send()
            .await
            .map_err(|err| {
                LoiZaloBotApi::new(
                    format!("Không gọi được {method}: {}", classify_reqwest_error(&err)),
                    method,
                    None,
                    None,
                )
            })?;

        let status = res.status();
        let status_code = status.as_u16();
        let is_success = status.is_success();

        let chu = res.text().await.map_err(|err| {
            LoiZaloBotApi::new(
                format!("Không gọi được {method}: {}", classify_reqwest_error(&err)),
                method,
                None,
                None,
            )
        })?;

        let phong_bi = serde_json::from_str::<Value>(&chu)
            .ok()
            .and_then(|v| match v {
                Value::Object(map) => Some(map),
                _ => None,
            });

        let Some(phong_bi) = phong_bi else {
            // Mask FIRST, then truncate to 200 characters so slicing never splits the token.
            let masked = self.mask_token(&chu);
            let preview = truncate_chars(&masked, 200);
            return Err(LoiZaloBotApi::new(
                format!("{method} trả về thân không phải JSON (HTTP {status_code}): {preview}"),
                method,
                Some(status_code),
                None,
            ));
        };

        let ok = phong_bi.get("ok").and_then(Value::as_bool) == Some(true);
        if !is_success || !ok {
            let error = phong_bi.get("error");
            let loi = first_text(&[
                phong_bi.get("description"),
                phong_bi.get("message"),
                error,
            ])
            .or_else(|| {
                error
                    .and_then(Value::as_object)
                    .and_then(|map| map.get("message"))
                    .map(value_to_display_string)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| format!("HTTP {status_code}"));

            let ma_loi = phong_bi.get("error_code").and_then(extract_error_code);
            let masked_loi = self.mask_token(&loi);
            return Err(LoiZaloBotApi::new(
                format!("{method} thất bại: {masked_loi}"),
                method,
                Some(status_code),
                ma_loi,
            ));
        }

        Ok(phong_bi.get("result").cloned().unwrap_or(Value::Null))
    }

    /// Checks that the token is alive and reads the bot info (`getMe`).
    pub async fn get_me(&self) -> Result<Value, LoiZaloBotApi> {
        let result = self.goi("getMe", None, None).await?;
        Ok(match result {
            Value::Object(_) => result,
            _ => Value::Object(Map::new()),
        })
    }

    /// Long polling (`getUpdates`). Adds a `+7000ms` HTTP timeout margin and maps `error_code == 408`
    /// (number or `"408"`) to `Ok(None)`.
    pub async fn get_updates(
        &self,
        timeout_giay: u64,
    ) -> Result<Option<ZaloBotUpdate>, LoiZaloBotApi> {
        let han_ms = timeout_giay.saturating_mul(1000).saturating_add(7_000);
        let kq = match self
            .goi(
                "getUpdates",
                Some(json!({ "timeout": timeout_giay })),
                Some(han_ms),
            )
            .await
        {
            Ok(v) => v,
            Err(err) => {
                if as_i64(err.ma_loi.as_deref()) == Some(MA_LOI_HET_HAN_CHO) {
                    return Ok(None);
                }
                return Err(err);
            }
        };

        let Some(obj) = kq.as_object() else {
            return Ok(None);
        };
        let has_event_name = obj
            .get("event_name")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        if !has_event_name {
            return Ok(None);
        }

        let update = serde_json::from_value::<ZaloBotUpdate>(kq).map_err(|err| {
            LoiZaloBotApi::new(
                format!(
                    "getUpdates trả về update không hợp lệ: {}",
                    self.mask_token(&err.to_string())
                ),
                "getUpdates",
                Some(200),
                None,
            )
        })?;
        Ok(Some(update))
    }

    /// Sends text (`sendMessage`). Default `parse_mode: None` sends plain text.
    pub async fn send_message(
        &self,
        chat_id: &str,
        text: &str,
        parse_mode: Option<&str>,
    ) -> Result<KetQuaGuiTin, LoiZaloBotApi> {
        let mut body = Map::new();
        body.insert("chat_id".to_string(), Value::String(chat_id.to_string()));
        body.insert("text".to_string(), Value::String(text.to_string()));
        if let Some(mode) = parse_mode.filter(|s| !s.is_empty()) {
            body.insert("parse_mode".to_string(), Value::String(mode.to_string()));
        }
        let res = self
            .goi("sendMessage", Some(Value::Object(body)), None)
            .await?;
        self.parse_ket_qua_gui_tin("sendMessage", res)
    }

    /// Sends a photo by public `http(s)://` URL (`sendPhoto`).
    pub async fn send_photo(
        &self,
        chat_id: &str,
        photo_url: &str,
        caption: Option<&str>,
    ) -> Result<KetQuaGuiTin, LoiZaloBotApi> {
        let mut body = Map::new();
        body.insert("chat_id".to_string(), Value::String(chat_id.to_string()));
        body.insert("photo".to_string(), Value::String(photo_url.to_string()));
        if let Some(cap) = caption.filter(|s| !s.is_empty()) {
            body.insert("caption".to_string(), Value::String(cap.to_string()));
        }
        let res = self
            .goi("sendPhoto", Some(Value::Object(body)), None)
            .await?;
        self.parse_ket_qua_gui_tin("sendPhoto", res)
    }

    /// Sends a chat action such as `"typing"` (`sendChatAction`).
    pub async fn send_chat_action(
        &self,
        chat_id: &str,
        action: &str,
    ) -> Result<Value, LoiZaloBotApi> {
        self.goi(
            "sendChatAction",
            Some(json!({ "chat_id": chat_id, "action": action })),
            None,
        )
        .await
    }

    /// Reads current webhook configuration (`getWebhookInfo`).
    pub async fn get_webhook_info(&self) -> Result<Value, LoiZaloBotApi> {
        let result = self.goi("getWebhookInfo", None, None).await?;
        Ok(match result {
            Value::Object(_) => result,
            _ => Value::Object(Map::new()),
        })
    }

    /// Deletes any registered webhook so long polling can run (`deleteWebhook`).
    pub async fn delete_webhook(&self) -> Result<Value, LoiZaloBotApi> {
        self.goi("deleteWebhook", None, None).await
    }

    /// Registers a public HTTPS webhook with a secret token (`setWebhook`).
    pub async fn set_webhook(
        &self,
        url: &str,
        secret_token: &str,
    ) -> Result<Value, LoiZaloBotApi> {
        self.goi(
            "setWebhook",
            Some(json!({ "url": url, "secret_token": secret_token })),
            None,
        )
        .await
    }

    fn parse_ket_qua_gui_tin(
        &self,
        method: &str,
        result: Value,
    ) -> Result<KetQuaGuiTin, LoiZaloBotApi> {
        match result {
            Value::Null => Ok(KetQuaGuiTin::default()),
            Value::Object(_) => serde_json::from_value::<KetQuaGuiTin>(result).map_err(|err| {
                LoiZaloBotApi::new(
                    format!(
                        "{method} trả về kết quả không hợp lệ: {}",
                        self.mask_token(&err.to_string())
                    ),
                    method,
                    Some(200),
                    None,
                )
            }),
            _ => Ok(KetQuaGuiTin::default()),
        }
    }
}

/// Convenience factory matching `tao_zalo_bot_client` in `client.py`.
pub fn tao_zalo_bot_client(
    token: impl Into<String>,
    goc_api: Option<&str>,
    timeout_ms: Option<u64>,
) -> Result<ZaloBotClient, LoiZaloBotApi> {
    ZaloBotClient::with_options(
        token,
        goc_api.unwrap_or(GOC_API_MAC_DINH),
        timeout_ms.unwrap_or(TIMEOUT_MAC_DINH_MS),
    )
}

fn classify_reqwest_error(err: &reqwest::Error) -> &'static str {
    if err.is_timeout() {
        "timeout"
    } else if err.is_connect() {
        "connect"
    } else {
        "request"
    }
}

fn first_text(candidates: &[Option<&Value>]) -> Option<String> {
    for candidate in candidates {
        if let Some(Value::String(s)) = candidate {
            if !s.is_empty() {
                return Some(s.clone());
            }
        }
    }
    None
}

fn value_to_display_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn extract_error_code(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        other => Some(other.to_string()),
    }
}

fn as_i64(value: Option<&str>) -> Option<i64> {
    value?.trim().parse::<i64>().ok()
}

fn truncate_chars(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}
