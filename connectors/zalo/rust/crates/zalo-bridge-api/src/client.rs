//! Signed HTTP client for the Bun Zalo bridge (`zca-js`).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::signing::signed_headers;

/// zca-js `ThreadType`: `0` = one-to-one, `1` = group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadKind {
    User = 0,
    Group = 1,
}

impl ThreadKind {
    pub fn as_i64(self) -> i64 {
        self as i64
    }
}

/// Error reported by the bridge or transport layer.
///
/// `kind`: `zalo_rejected` | `transport` | `bridge_disabled` | `kill_switch`
/// | `rate_limited` | `not_running` | `blocked` | `bad_request` | `unauthorized`.
/// `code` is populated only for `zalo_rejected`.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{kind}: {message}")]
pub struct ZaloBridgeError {
    pub kind: String,
    pub message: String,
    pub code: Option<i64>,
}

impl ZaloBridgeError {
    pub fn new(kind: impl Into<String>, message: impl Into<String>, code: Option<i64>) -> Self {
        Self {
            kind: kind.into(),
            message: message.into(),
            code,
        }
    }
}

/// Current bridge session state of a personal account.
#[derive(Debug, Clone)]
pub struct BridgeAccountState {
    pub account_id: String,
    /// `stopped|connecting|connected|disconnected|session_dead|logged_out|blocked`.
    pub state: String,
    pub own_id: String,
}

/// Current QR login flow status.
#[derive(Debug, Clone)]
pub struct BridgeQrStatus {
    /// `idle|starting|waiting_scan|scanned|success|declined|error|timeout`.
    pub state: String,
    pub qr_png_base64: Option<String>,
    pub error: Option<String>,
}

/// Rich-text style span sent to the bridge (`{start, len, st}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeStyleSpan {
    pub start: usize,
    pub len: usize,
    pub st: String,
}

fn value_to_string(value: Option<&Value>, default: &str) -> String {
    match value {
        None | Some(Value::Null) => default.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => {
            if *b {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    }
}

fn error_from(payload: &Map<String, Value>, status_code: u16) -> ZaloBridgeError {
    if let Some(Value::Object(fields)) = payload.get("error") {
        let kind = value_to_string(fields.get("kind"), "transport");
        let message = value_to_string(fields.get("message"), "");
        let code = fields.get("code").and_then(Value::as_i64);
        return ZaloBridgeError::new(kind, message, code);
    }
    ZaloBridgeError::new(
        "transport",
        format!("unexpected bridge answer (HTTP {status_code})"),
        None,
    )
}

fn qr_status_from(payload: &Map<String, Value>) -> BridgeQrStatus {
    let state = value_to_string(payload.get("state"), "idle");
    let qr_png_base64 = payload
        .get("qr_png_base64")
        .and_then(Value::as_str)
        .map(str::to_string);
    let error = payload
        .get("error")
        .and_then(Value::as_str)
        .map(str::to_string);
    BridgeQrStatus {
        state,
        qr_png_base64,
        error,
    }
}

fn now_unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// Signed HTTP client for one running bridge instance (base URL + HMAC secret).
#[derive(Clone)]
pub struct BridgeClient {
    base_url: String,
    secret: String,
    http: reqwest::Client,
}

impl BridgeClient {
    /// Build a loopback bridge client with proxy bypass (`no_proxy`) and 20s timeout.
    pub fn new(base_url: String, secret: String) -> Self {
        Self::with_timeout(base_url, secret, Duration::from_secs(20))
    }

    /// Build a loopback bridge client with a custom request timeout.
    pub fn with_timeout(base_url: String, secret: String, timeout: Duration) -> Self {
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(timeout)
            .build()
            .expect("failed to build reqwest bridge client");
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            secret,
            http,
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn secret(&self) -> &str {
        &self.secret
    }

    fn url(&self, path: &str) -> String {
        if path.starts_with('/') {
            format!("{}{}", self.base_url, path)
        } else {
            format!("{}/{}", self.base_url, path)
        }
    }

    /// Send a signed JSON request to the bridge and validate `{ "ok": true }`.
    pub async fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        params: Option<&[(&str, &str)]>,
    ) -> Result<Map<String, Value>, ZaloBridgeError> {
        let http_method = reqwest::Method::from_bytes(method.as_bytes()).map_err(|err| {
            ZaloBridgeError::new("bad_request", format!("invalid HTTP method: {err}"), None)
        })?;
        let raw = match body {
            None => Vec::new(),
            Some(value) => serde_json::to_vec(value).map_err(|err| {
                ZaloBridgeError::new(
                    "bad_request",
                    format!("failed to serialize request body: {err}"),
                    None,
                )
            })?,
        };
        let now_s = now_unix_seconds();
        let mut req = self
            .http
            .request(http_method, self.url(path))
            .header(http::header::CONTENT_TYPE, "application/json");
        for (name, value) in signed_headers(&self.secret, &raw, now_s) {
            req = req.header(name, value);
        }
        if let Some(query) = params {
            req = req.query(query);
        }
        if !raw.is_empty() {
            req = req.body(raw);
        }

        let response = req
            .send()
            .await
            .map_err(|err| ZaloBridgeError::new("transport", err.to_string(), None))?;
        let status_code = response.status().as_u16();
        let bytes = response
            .bytes()
            .await
            .map_err(|err| ZaloBridgeError::new("transport", err.to_string(), None))?;
        let payload: Value = serde_json::from_slice(&bytes).map_err(|_| {
            ZaloBridgeError::new(
                "transport",
                format!("non-JSON bridge answer (HTTP {status_code})"),
                None,
            )
        })?;
        let answer = match payload {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        let is_ok = answer.get("ok").and_then(Value::as_bool) == Some(true);
        if status_code >= 400 || !is_ok {
            return Err(error_from(&answer, status_code));
        }
        Ok(answer)
    }

    /// Check `GET /health` without raising errors.
    pub async fn health(&self) -> bool {
        match self.http.get(self.url("/health")).send().await {
            Ok(response) => response.status() == reqwest::StatusCode::OK,
            Err(_) => false,
        }
    }

    /// Log in with stored credential and start the account listener; returns `own_id`.
    pub async fn start_account(
        &self,
        account_id: &str,
        credential: &Value,
    ) -> Result<String, ZaloBridgeError> {
        let body = json!({
            "credential": credential,
            "kill_switch": {
                "on": false,
                "scope": "proactive"
            }
        });
        let payload = self
            .request(
                "POST",
                &format!("/v1/accounts/{account_id}/start"),
                Some(&body),
                None,
            )
            .await?;
        Ok(value_to_string(payload.get("own_id"), ""))
    }

    /// Stop an account listener on the bridge.
    pub async fn stop_account(&self, account_id: &str) -> Result<(), ZaloBridgeError> {
        let body = json!({});
        self.request(
            "POST",
            &format!("/v1/accounts/{account_id}/stop"),
            Some(&body),
            None,
        )
        .await?;
        Ok(())
    }

    /// Fetch the bridge session state for an account.
    pub async fn get_state(&self, account_id: &str) -> Result<BridgeAccountState, ZaloBridgeError> {
        let payload = self
            .request(
                "GET",
                &format!("/v1/accounts/{account_id}/state"),
                None,
                None,
            )
            .await?;
        Ok(BridgeAccountState {
            account_id: account_id.to_string(),
            state: value_to_string(payload.get("state"), "stopped"),
            own_id: value_to_string(payload.get("own_id"), ""),
        })
    }

    /// Start a QR login flow for an account.
    pub async fn start_qr_login(
        &self,
        account_id: &str,
    ) -> Result<BridgeQrStatus, ZaloBridgeError> {
        let body = json!({});
        let payload = self
            .request(
                "POST",
                &format!("/v1/accounts/{account_id}/login/qr"),
                Some(&body),
                None,
            )
            .await?;
        Ok(qr_status_from(&payload))
    }

    /// Poll the current QR login status for an account.
    pub async fn get_qr_login(&self, account_id: &str) -> Result<BridgeQrStatus, ZaloBridgeError> {
        let payload = self
            .request(
                "GET",
                &format!("/v1/accounts/{account_id}/login/qr"),
                None,
                None,
            )
            .await?;
        Ok(qr_status_from(&payload))
    }

    /// Create an account-scoped API handle.
    pub fn account(&self, account_id: &str, own_id: &str) -> BridgeAccountApi {
        BridgeAccountApi {
            client: self.clone(),
            account_id: account_id.to_string(),
            own_id: own_id.to_string(),
        }
    }

    /// Fetch the catalog of available `zca-js` actions exposed by the bridge.
    pub async fn list_action_catalog(&self) -> Result<Map<String, Value>, ZaloBridgeError> {
        self.request("GET", "/v1/actions/catalog", None, None).await
    }
}

/// Account-scoped bridge operations mirroring the `zca-js` `API` object.
#[derive(Clone)]
pub struct BridgeAccountApi {
    client: BridgeClient,
    account_id: String,
    own_id: String,
}

impl BridgeAccountApi {
    pub fn account_id(&self) -> &str {
        &self.account_id
    }

    pub fn own_id(&self) -> &str {
        &self.own_id
    }

    fn path(&self, suffix: &str) -> String {
        format!("/v1/accounts/{}/{}", self.account_id, suffix)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn send_message(
        &self,
        text: &str,
        thread_id: &str,
        thread_type: ThreadKind,
        styles: &[BridgeStyleSpan],
        quote: Option<&Value>,
        attachments: &[Value],
        mentions: &[Value],
        proactive: bool,
    ) -> Result<Map<String, Value>, ZaloBridgeError> {
        let mut body = Map::new();
        body.insert("thread_id".to_string(), Value::String(thread_id.to_string()));
        body.insert(
            "thread_type".to_string(),
            Value::Number(thread_type.as_i64().into()),
        );
        body.insert("text".to_string(), Value::String(text.to_string()));
        body.insert("proactive".to_string(), Value::Bool(proactive));
        if !styles.is_empty() {
            let encoded = serde_json::to_value(styles).map_err(|err| {
                ZaloBridgeError::new(
                    "bad_request",
                    format!("failed to serialize styles: {err}"),
                    None,
                )
            })?;
            body.insert("styles".to_string(), encoded);
        }
        if let Some(q) = quote {
            body.insert("quote".to_string(), q.clone());
        }
        if !attachments.is_empty() {
            body.insert(
                "attachments".to_string(),
                Value::Array(attachments.to_vec()),
            );
        }
        if !mentions.is_empty() {
            body.insert("mentions".to_string(), Value::Array(mentions.to_vec()));
        }
        let payload = Value::Object(body);
        self.client
            .request("POST", &self.path("send"), Some(&payload), None)
            .await
    }

    pub async fn send_typing_event(
        &self,
        thread_id: &str,
        thread_type: ThreadKind,
    ) -> Result<(), ZaloBridgeError> {
        let body = json!({
            "thread_id": thread_id,
            "thread_type": thread_type.as_i64(),
        });
        self.client
            .request("POST", &self.path("typing"), Some(&body), None)
            .await?;
        Ok(())
    }

    pub async fn send_delivered_event(
        &self,
        params: &[Value],
        thread_type: ThreadKind,
    ) -> Result<(), ZaloBridgeError> {
        let body = json!({
            "is_seen": false,
            "params": params,
            "thread_type": thread_type.as_i64(),
        });
        self.client
            .request("POST", &self.path("receipts/delivered"), Some(&body), None)
            .await?;
        Ok(())
    }

    pub async fn send_seen_event(
        &self,
        params: &[Value],
        thread_type: ThreadKind,
    ) -> Result<(), ZaloBridgeError> {
        let body = json!({
            "params": params,
            "thread_type": thread_type.as_i64(),
        });
        self.client
            .request("POST", &self.path("receipts/seen"), Some(&body), None)
            .await?;
        Ok(())
    }

    pub async fn add_reaction(
        &self,
        icon_key: &str,
        msg_id: &str,
        cli_msg_id: &str,
        thread_id: &str,
        thread_type: ThreadKind,
    ) -> Result<(), ZaloBridgeError> {
        let body = json!({
            "icon_key": icon_key,
            "msg_id": msg_id,
            "cli_msg_id": cli_msg_id,
            "thread_id": thread_id,
            "thread_type": thread_type.as_i64(),
        });
        self.client
            .request("POST", &self.path("reaction"), Some(&body), None)
            .await?;
        Ok(())
    }

    pub async fn get_user_info(
        &self,
        uid: &str,
    ) -> Result<Map<String, Value>, ZaloBridgeError> {
        let payload = self
            .client
            .request("GET", &self.path("user-info"), None, Some(&[("uid", uid)]))
            .await?;
        Ok(match payload.get("data") {
            Some(Value::Object(map)) => map.clone(),
            _ => Map::new(),
        })
    }

    pub async fn get_group_info(
        &self,
        thread_id: &str,
    ) -> Result<Map<String, Value>, ZaloBridgeError> {
        let payload = self
            .client
            .request(
                "GET",
                &self.path("group-info"),
                None,
                Some(&[("thread_id", thread_id)]),
            )
            .await?;
        Ok(match payload.get("data") {
            Some(Value::Object(map)) => map.clone(),
            _ => Map::new(),
        })
    }

    pub async fn get_group_history(
        &self,
        thread_id: &str,
        count: usize,
    ) -> Result<Vec<Value>, ZaloBridgeError> {
        let count_str = count.clamp(1, 200).to_string();
        let payload = self
            .client
            .request(
                "GET",
                &self.path("group-history"),
                None,
                Some(&[("thread_id", thread_id), ("count", &count_str)]),
            )
            .await?;
        let messages = payload
            .get("messages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(messages)
    }

    pub async fn get_all_groups(&self) -> Result<Vec<Map<String, Value>>, ZaloBridgeError> {
        let payload = self
            .client
            .request("GET", &self.path("groups"), None, None)
            .await?;
        let groups = payload
            .get("groups")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_object().cloned())
                    .collect()
            })
            .unwrap_or_default();
        Ok(groups)
    }

    pub async fn get_all_friends(&self) -> Result<Vec<Map<String, Value>>, ZaloBridgeError> {
        let payload = self
            .client
            .request("GET", &self.path("friends"), None, None)
            .await?;
        let friends = payload
            .get("friends")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_object().cloned())
                    .collect()
            })
            .unwrap_or_default();
        Ok(friends)
    }

    pub async fn accept_friend_request(&self, uid: &str) -> Result<(), ZaloBridgeError> {
        let body = json!({ "uid": uid });
        self.client
            .request("POST", &self.path("friends/accept"), Some(&body), None)
            .await?;
        Ok(())
    }

    pub async fn reject_friend_request(&self, uid: &str) -> Result<(), ZaloBridgeError> {
        let body = json!({ "uid": uid });
        self.client
            .request("POST", &self.path("friends/reject"), Some(&body), None)
            .await?;
        Ok(())
    }

    pub async fn call_action(
        &self,
        action: &str,
        args: &[Value],
        proactive: bool,
    ) -> Result<Map<String, Value>, ZaloBridgeError> {
        let body = json!({
            "action": action,
            "args": args,
            "proactive": proactive,
        });
        self.client
            .request("POST", &self.path("actions"), Some(&body), None)
            .await
    }

    pub async fn get_recent_events(
        &self,
        kind: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Value>, ZaloBridgeError> {
        let limit_str = limit.clamp(1, 200).to_string();
        let mut params: Vec<(&str, &str)> = vec![("limit", &limit_str)];
        if let Some(k) = kind.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(("kind", k));
        }
        let payload = self
            .client
            .request("GET", &self.path("events"), None, Some(&params))
            .await?;
        let events = payload
            .get("events")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(events)
    }
}
