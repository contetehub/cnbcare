//! HTTP có ký tới API nội bộ của CRM.
//!
//! `X-Hub-Timestamp` = giây Unix; `X-Hub-Signature` = hex thường của
//! `HMAC-SHA256(khóa, "{ts}\n{METHOD}\n{path}\n" + body)`. `path` là path đã mã hóa đúng như gửi trên dây, không kèm
//! query; `body` là đúng các byte gửi đi, rỗng khi không có body.
//!
//! Khóa, chữ ký, mã đơn và nội dung gửi nhận không bao giờ vào log hay thông báo lỗi.

use std::time::Duration;

use agent_proto::{PluginContext, ToolOutput};
use chrono::Utc;
use hmac::{Hmac, Mac};
use reqwest::{redirect, Client, Method, Url};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use sha2::Sha256;
use tracing::warn;

const URL_ENV: &str = "HUB_API_INTERNAL_URL";
const KEY_ENV: &str = "PEMA_HUB_INTERNAL_KEY";
const DEFAULT_URL: &str = "http://api:8000";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_RESPONSE_BYTES: usize = 2_000_000;
const MAX_MESSAGE_CHARS: usize = 300;
const MAX_CODE_CHARS: usize = 100;

pub(crate) const READ_TIMEOUT_S: u64 = 25;
pub(crate) const WRITE_TIMEOUT_S: u64 = 60;
/// Hạn của công cụ phải dài hơn hạn HTTP: hết hạn thì mã ở đây trả lời, không phải bộ chạy công cụ cắt ngang.
pub(crate) const TOOL_TIMEOUT_MARGIN_S: u64 = 5;

/// Kết quả không thành công của một lần gọi.
#[derive(Debug)]
pub(crate) enum HubError {
    MissingKey,
    BadSetup,
    /// Yêu cầu chưa tới API.
    NotSent,
    /// Yêu cầu có thể đã tới API mà không có câu trả lời đọc được.
    NoAnswer,
    /// `message` là câu lỗi của API, đã che số điện thoại và cắt ngắn.
    Status { status: u16, message: String },
}

impl HubError {
    /// Lệnh ghi có thể đã được thực hiện.
    fn outcome_unknown(&self) -> bool {
        match self {
            Self::NoAnswer => true,
            Self::Status { status, .. } => !(400..500).contains(status) || *status == 408,
            Self::MissingKey | Self::BadSetup | Self::NotSent => false,
        }
    }

    /// Câu lỗi cho công cụ nội bộ chỉ đọc.
    pub(crate) fn read_error(&self) -> ToolOutput {
        ToolOutput::err(self.describe())
    }

    /// Câu lỗi cho lệnh ghi. `check_hint` nói cách kiểm tra lại khi chưa rõ kết quả.
    pub(crate) fn write_error(&self, check_hint: &str) -> ToolOutput {
        if self.outcome_unknown() {
            unknown_outcome(&self.describe(), check_hint)
        } else {
            ToolOutput::err(format!("Chưa thực hiện. {}", self.describe()))
        }
    }

    pub(crate) fn describe(&self) -> String {
        match self {
            Self::MissingKey => format!("Chưa cấu hình {KEY_ENV}"),
            Self::BadSetup => format!("{URL_ENV} không hợp lệ hoặc không tạo được kết nối HTTP."),
            Self::NotSent => "Không kết nối được API CRM.".to_string(),
            Self::NoAnswer => "API CRM không trả lời đọc được.".to_string(),
            Self::Status { status, message } if message.is_empty() => {
                format!("API CRM trả lỗi HTTP {status}.")
            }
            Self::Status { status, message } => format!("API CRM trả lỗi HTTP {status}: {message}"),
        }
    }
}

/// Lệnh ghi chưa rõ kết quả: model không được gọi lại.
pub(crate) fn unknown_outcome(reason: &str, check_hint: &str) -> ToolOutput {
    ToolOutput::err(format!(
        "CHƯA RÕ KẾT QUẢ, cần kiểm tra lại. {reason} Lệnh có thể đã được thực hiện: KHÔNG gọi lại công cụ này. {check_hint}"
    ))
}

pub(crate) struct HubClient {
    http: Option<Client>,
    base: Option<Url>,
    key: String,
}

impl HubClient {
    /// Thiếu khóa hay sai địa chỉ không làm hỏng lúc khởi động: từng công cụ trả lỗi khi được gọi.
    pub(crate) fn from_context(ctx: &PluginContext) -> Self {
        let key = setting(ctx, KEY_ENV).unwrap_or_default();
        if key.is_empty() {
            warn!("{KEY_ENV} is not set; platform_tools will answer with an error");
        }
        let raw = setting(ctx, URL_ENV).unwrap_or_else(|| DEFAULT_URL.to_string());
        let base = Url::parse(raw.trim_end_matches('/'))
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https") && url.has_host());
        if base.is_none() {
            warn!("{URL_ENV} is not an http(s) URL; platform_tools will answer with an error");
        }
        // Không giữ kết nối rảnh: kết nối cũ bị đóng giữa chừng sẽ biến một lệnh ghi thành "chưa rõ kết quả".
        let http = Client::builder()
            .no_proxy()
            .redirect(redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .pool_max_idle_per_host(0)
            .build()
            .ok();
        Self { http, base, key }
    }

    pub(crate) async fn get(&self, op: &str, path: &str) -> Result<Value, HubError> {
        self.send(op, Method::GET, path, None, READ_TIMEOUT_S).await
    }

    /// POST chỉ để tính hay kiểm tra, không đổi dữ liệu.
    pub(crate) async fn query(
        &self,
        op: &str,
        path: &str,
        body: &impl Serialize,
    ) -> Result<Value, HubError> {
        let bytes = serde_json::to_vec(body).map_err(|_| HubError::NotSent)?;
        self.send(op, Method::POST, path, Some(bytes), READ_TIMEOUT_S)
            .await
    }

    /// POST có tác động. Chỉ gửi một lần, không bao giờ tự gửi lại.
    pub(crate) async fn write(
        &self,
        op: &str,
        path: &str,
        body: Option<&(impl Serialize + Sync)>,
    ) -> Result<Value, HubError> {
        let bytes = match body {
            Some(body) => Some(serde_json::to_vec(body).map_err(|_| HubError::NotSent)?),
            None => None,
        };
        self.send(op, Method::POST, path, bytes, WRITE_TIMEOUT_S)
            .await
    }

    async fn send(
        &self,
        op: &str,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        timeout_s: u64,
    ) -> Result<Value, HubError> {
        if self.key.is_empty() {
            return Err(HubError::MissingKey);
        }
        let (Some(http), Some(base)) = (&self.http, &self.base) else {
            return Err(HubError::BadSetup);
        };
        let url = Url::parse(&format!("{}{path}", base.as_str().trim_end_matches('/')))
            .map_err(|_| HubError::BadSetup)?;

        let timestamp = Utc::now().timestamp();
        let signed_path = match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_string(),
        };
        let signature = sign(
            &self.key,
            timestamp,
            method.as_str(),
            &signed_path,
            body.as_deref().unwrap_or_default(),
        );
        let mut request = http
            .request(method, url)
            .timeout(Duration::from_secs(timeout_s))
            .header("X-Hub-Timestamp", timestamp.to_string())
            .header("X-Hub-Signature", signature);
        if let Some(bytes) = body {
            request = request
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(bytes);
        }

        let mut response = request.send().await.map_err(|err| {
            let not_sent = err.is_connect() || err.is_builder();
            warn!(
                op,
                timeout = err.is_timeout(),
                not_sent,
                "hub API request failed"
            );
            if not_sent {
                HubError::NotSent
            } else {
                HubError::NoAnswer
            }
        })?;

        let status = response.status();
        let mut raw = Vec::new();
        let complete = loop {
            match response.chunk().await {
                Ok(Some(chunk)) if raw.len() + chunk.len() <= MAX_RESPONSE_BYTES => {
                    raw.extend_from_slice(&chunk);
                }
                Ok(None) => break true,
                Ok(Some(_)) | Err(_) => break false,
            }
        };
        let parsed = if complete {
            serde_json::from_slice::<Value>(&raw).ok()
        } else {
            None
        };

        if !status.is_success() {
            warn!(
                op,
                status = status.as_u16(),
                "hub API answered with an error"
            );
            let message = parsed
                .as_ref()
                .and_then(|v| v.pointer("/error/message"))
                .and_then(Value::as_str)
                .map(safe_message)
                .unwrap_or_default();
            return Err(HubError::Status {
                status: status.as_u16(),
                message,
            });
        }
        match parsed {
            Some(value) if value.is_object() => Ok(value),
            _ => {
                warn!(op, "hub API answered 2xx without a readable JSON object");
                Err(HubError::NoAnswer)
            }
        }
    }
}

/// `env_secrets` chỉ có biến mà `plugin.toml` khai trong `requires_env` (thiếu là agent không khởi động); hai biến này
/// được phép thiếu nên đọc thêm từ môi trường của tiến trình.
fn setting(ctx: &PluginContext, name: &str) -> Option<String> {
    ctx.env_secrets
        .get(name)
        .cloned()
        .or_else(|| std::env::var(name).ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn sign(key: &str, timestamp: i64, method: &str, path: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes())
        .expect("HMAC-SHA256 accepts any key length");
    mac.update(format!("{timestamp}\n{method}\n{path}\n").as_bytes());
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

/// Mã vận đơn hoặc mã đơn riêng: chữ, số, `.`, `_`, `-`; bắt đầu bằng chữ hoặc số; không có `..`.
pub(crate) fn valid_code(code: &str) -> bool {
    code.chars().count() <= MAX_CODE_CHARS
        && code.chars().next().is_some_and(char::is_alphanumeric)
        && code
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && !code.contains("..")
}

/// Kiểm mã rồi mã hóa phần trăm thành đúng một đoạn path.
pub(crate) fn code_segment(raw: &str) -> Result<String, ToolOutput> {
    let code = raw.trim();
    if !valid_code(code) {
        return Err(ToolOutput::err(
            "Mã vận đơn không hợp lệ: chỉ gồm chữ, số, dấu chấm, gạch dưới, gạch ngang.",
        ));
    }
    let mut segment = String::with_capacity(code.len());
    for byte in code.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-') {
            segment.push(char::from(byte));
        } else {
            segment.push_str(&format!("%{byte:02X}"));
        }
    }
    Ok(segment)
}

/// Đọc tham số. Câu lỗi chỉ nêu tên trường hoặc kiểu cần có, không chép lại giá trị.
pub(crate) fn parse_args<T: DeserializeOwned>(args: Value) -> Result<T, ToolOutput> {
    serde_json::from_value(args).map_err(|err| {
        let text = err.to_string();
        let reason = if text.starts_with("missing field") || text.starts_with("unknown field") {
            text
        } else {
            match text.rsplit_once("expected ") {
                Some((_, expected)) => format!("sai kiểu hoặc sai giá trị, cần {expected}"),
                None => "sai kiểu hoặc sai giá trị".to_string(),
            }
        };
        ToolOutput::err(format!("Tham số không hợp lệ: {reason}"))
    })
}

fn safe_message(raw: &str) -> String {
    let flat = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    mask_phones(&flat).chars().take(MAX_MESSAGE_CHARS).collect()
}

/// Che dãy từ 9 chữ số trở lên bắt đầu bằng `0` hoặc `84`, kể cả khi viết cách bằng dấu cách, chấm, gạch ngang.
fn mask_phones(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_ascii_digit() {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let start = i;
        let mut end = i;
        let mut digits = String::new();
        while i < chars.len() {
            if chars[i].is_ascii_digit() {
                digits.push(chars[i]);
                i += 1;
                end = i;
            } else if matches!(chars[i], ' ' | '.' | '-')
                && chars.get(i + 1).is_some_and(char::is_ascii_digit)
            {
                i += 1;
            } else {
                break;
            }
        }
        if digits.len() >= 9 && (digits.starts_with('0') || digits.starts_with("84")) {
            out.push_str("[đã che]");
        } else {
            out.extend(&chars[start..end]);
        }
    }
    out
}
