//! TypeSafe's evaluation API (`POST https://api.typesafe.ai/v1/systemone`): one request per state,
//! all the questions of the call in it. One call of [`JevClient::ask_many`] runs its requests
//! together, a few at a time, within one deadline. Every failure becomes a
//! [`JudgeUnavailableError`] whose message is a sentence a person can read; it never carries the
//! key and never anything TypeSafe sent back beyond its status.

use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use agent_proto::JudgeUnavailableError;
use futures::stream::{self, StreamExt, TryStreamExt};
use reqwest::{Client, NoProxy, Proxy, StatusCode};
use serde_json::{json, Map, Value};

/// TypeSafe's evaluation endpoint.
pub const ENDPOINT: &str = "https://api.typesafe.ai/v1/systemone";
/// Wait before the one retry of a request TypeSafe could not take.
pub const RETRY_AFTER_S: f64 = 0.3;
/// Rate limit, a request cut off half way (499) and overload: asked once more after a short wait.
pub const RETRIED: &[u16] = &[429, 499, 529];

const TOO_SLOW: &str = "TypeSafe không trả lời kịp.";
const UNREADABLE: &str = "TypeSafe trả về dữ liệu không đọc được.";

/// What a call used, counted as the answers come in (a call that fails half way still paid).
#[derive(Debug, Default)]
pub struct Meter {
    calls: AtomicI64,
    tokens: AtomicI64,
}

impl Meter {
    /// Creates an empty meter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests answered so far.
    pub fn calls(&self) -> i64 {
        self.calls.load(Ordering::Relaxed)
    }

    /// Input tokens billed so far.
    pub fn tokens(&self) -> i64 {
        self.tokens.load(Ordering::Relaxed)
    }

    fn add(&self, tokens: i64) {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.tokens.fetch_add(tokens, Ordering::Relaxed);
    }
}

/// The variable of the environment under either spelling (`HTTPS_PROXY` or `https_proxy`).
fn env_proxy(name: &str) -> Option<String> {
    [name.to_string(), name.to_ascii_lowercase()]
        .iter()
        .find_map(|key| std::env::var(key).ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Builds the HTTP client: no redirects, and the `HTTP_PROXY`/`HTTPS_PROXY`/`NO_PROXY` of the
/// environment honoured.
fn build_http() -> Client {
    let mut builder = Client::builder().redirect(reqwest::redirect::Policy::none());
    let no_proxy = NoProxy::from_env();
    if let Some(url) = env_proxy("HTTPS_PROXY") {
        match Proxy::https(&url) {
            Ok(proxy) => builder = builder.proxy(proxy.no_proxy(no_proxy.clone())),
            Err(err) => tracing::warn!(error = %err, "HTTPS_PROXY is not a proxy URL; ignored"),
        }
    }
    if let Some(url) = env_proxy("HTTP_PROXY") {
        match Proxy::http(&url) {
            Ok(proxy) => builder = builder.proxy(proxy.no_proxy(no_proxy)),
            Err(err) => tracing::warn!(error = %err, "HTTP_PROXY is not a proxy URL; ignored"),
        }
    }
    builder.build().unwrap_or_else(|err| {
        tracing::warn!(error = %err, "the Jev HTTP client fell back to the defaults");
        Client::new()
    })
}

/// The client of TypeSafe's evaluation API.
#[derive(Debug, Clone)]
pub struct JevClient {
    http: Client,
    endpoint: String,
}

impl Default for JevClient {
    fn default() -> Self {
        Self::new()
    }
}

impl JevClient {
    /// A client of the real endpoint.
    pub fn new() -> Self {
        Self::with_endpoint(ENDPOINT)
    }

    /// A client of another endpoint (a fake TypeSafe).
    pub fn with_endpoint(endpoint: impl Into<String>) -> Self {
        Self {
            http: build_http(),
            endpoint: endpoint.into(),
        }
    }

    /// The answers of each state, in order. Fails when one request fails or the whole takes more
    /// than `timeout_s`.
    pub async fn ask_many(
        &self,
        key: &str,
        model: &str,
        states: &[Value],
        questions: &Map<String, Value>,
        timeout_s: f64,
        concurrency: usize,
        meter: &Meter,
    ) -> Result<Vec<Value>, JudgeUnavailableError> {
        let deadline = Duration::from_secs_f64(timeout_s.clamp(0.001, 3600.0));
        // Built up front: a stream over a borrowing closure is not `Send` for every lifetime,
        // which the `async_trait` futures above this one need.
        let requests: Vec<_> = states
            .iter()
            .map(|state| {
                let body = json!({ "model": model, "state": state, "questions": questions });
                Box::pin(self.request(key, body, questions, meter, deadline))
            })
            .collect();
        let work = stream::iter(requests)
            .buffered(concurrency.max(1))
            .try_collect::<Vec<Value>>();
        match tokio::time::timeout(deadline, work).await {
            Ok(result) => result,
            Err(_) => Err(JudgeUnavailableError(TOO_SLOW.to_string())),
        }
    }

    async fn request(
        &self,
        key: &str,
        body: Value,
        questions: &Map<String, Value>,
        meter: &Meter,
        deadline: Duration,
    ) -> Result<Value, JudgeUnavailableError> {
        let mut response = self.post(key, &body, deadline).await?;
        if RETRIED.contains(&response.status().as_u16()) {
            tokio::time::sleep(Duration::from_secs_f64(RETRY_AFTER_S)).await;
            response = self.post(key, &body, deadline).await?;
        }
        let status = response.status();
        if status.as_u16() >= 400 {
            return Err(http_error(status));
        }
        let payload: Value = response
            .json()
            .await
            .map_err(|_| JudgeUnavailableError(UNREADABLE.to_string()))?;
        answers(&payload, questions, meter)
    }

    async fn post(
        &self,
        key: &str,
        body: &Value,
        deadline: Duration,
    ) -> Result<reqwest::Response, JudgeUnavailableError> {
        self.http
            .post(&self.endpoint)
            .bearer_auth(key)
            .json(body)
            .timeout(deadline)
            .send()
            .await
            .map_err(|err| {
                if err.is_timeout() {
                    JudgeUnavailableError(TOO_SLOW.to_string())
                } else {
                    JudgeUnavailableError("Không kết nối được tới api.typesafe.ai.".to_string())
                }
            })
    }
}

/// A sentence a person can read for a failed HTTP status.
fn http_error(status: StatusCode) -> JudgeUnavailableError {
    let code = status.as_u16();
    let message = match code {
        401 | 402 | 403 => "Khóa TypeSafe sai, hết hạn hoặc hết tiền.".to_string(),
        429 => "TypeSafe đang giới hạn lượt gọi.".to_string(),
        499 => "TypeSafe ngắt kết nối giữa chừng (HTTP 499).".to_string(),
        c if c >= 500 => format!("TypeSafe lỗi hoặc quá tải (HTTP {c})."),
        c => format!("TypeSafe từ chối yêu cầu (HTTP {c}); kiểm tra tên model."),
    };
    JudgeUnavailableError(message)
}

/// The answers to the questions asked, counted on `meter`; unreadable when one is missing.
fn answers(
    payload: &Value,
    questions: &Map<String, Value>,
    meter: &Meter,
) -> Result<Value, JudgeUnavailableError> {
    let unreadable = || JudgeUnavailableError(UNREADABLE.to_string());
    let found = payload
        .get("answers")
        .and_then(Value::as_object)
        .ok_or_else(unreadable)?;
    let tokens = match payload.get("usage") {
        None | Some(Value::Null) => 0,
        Some(Value::Object(usage)) => match usage.get("input_tokens") {
            None => 0,
            Some(Value::Number(n)) => n
                .as_i64()
                .or_else(|| n.as_f64().map(|f| f as i64))
                .ok_or_else(unreadable)?,
            Some(Value::String(s)) => s.trim().parse::<i64>().map_err(|_| unreadable())?,
            Some(_) => return Err(unreadable()),
        },
        Some(_) => return Err(unreadable()),
    };
    let valid = questions.keys().all(|name| readable(found.get(name)));
    meter.add(tokens);
    if !valid {
        return Err(unreadable());
    }
    let picked: Map<String, Value> = questions
        .keys()
        .filter_map(|name| found.get(name).map(|answer| (name.clone(), answer.clone())))
        .collect();
    Ok(Value::Object(picked))
}

/// An answer with the number its type promises: `noul` a probability, the others a type.
fn readable(answer: Option<&Value>) -> bool {
    let Some(found) = answer.and_then(Value::as_object) else {
        return false;
    };
    if found.get("type").and_then(Value::as_str) == Some("noul") {
        return found
            .get("noul")
            .and_then(Value::as_f64)
            .is_some_and(|p| p.is_finite() && (0.0..=1.0).contains(&p));
    }
    found.contains_key("type")
}
