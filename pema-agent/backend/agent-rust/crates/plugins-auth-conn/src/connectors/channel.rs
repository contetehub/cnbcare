//! One chat channel of an external connector, implementing `agent_proto::ChannelAdapter`.
//!
//! Outbound requests (`/send`, `/typing`) are signed with HMAC-SHA256 and sent directly
//! via `reqwest::Client::builder().no_proxy()` so Docker-internal connector callbacks
//! (e.g. `http://zalo:8089/send`) bypass any `HTTP_PROXY`/`HTTPS_PROXY` egress proxy.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use agent_proto::{
    ChannelAdapter, ChannelCapabilities, ChannelReceiver, ChannelSendError, InboundMessage,
    OutboundMessage, TypingNotify,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tracing::debug;

use crate::connectors::assignments::NotReady;
use crate::connectors::signing::signed_headers;

pub const SEND_TIMEOUT_S: u64 = 60;
pub const SEND_ATTACHMENT_TIMEOUT_S: u64 = 90;
pub const TYPING_TIMEOUT_S: u64 = 5;
pub const MAX_ERROR_CHARS: usize = 300;

/// What a channel asks the plugin state before it sends.
#[async_trait]
pub trait ConnectorKeyLookup: Send + Sync {
    /// The connector's active plaintext key (`None` when unknown, disabled, or revoked).
    async fn key(&self, connector: &str) -> Option<String>;
    /// Whether the role assigned to the channel lets a turn on `channel` (base or `ops-*`) reply.
    fn may_reply(&self, channel: &str) -> Result<bool, NotReady>;
}

#[derive(Debug, Error)]
pub enum ChannelInboundError {
    #[error("channel {0} is not started yet")]
    NotStarted(String),
    #[error(transparent)]
    Receive(#[from] anyhow::Error),
}

/// What the connector registered for a channel (`channel:<name>` record without `seen_at`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelSettings {
    pub connector: String,
    pub callback_url: String,
    #[serde(default)]
    pub max_text_chars: Option<usize>,
    #[serde(default)]
    pub markdown: bool,
    #[serde(default)]
    pub rules: String,
    #[serde(default)]
    pub disabled_tools: Vec<String>,
    /// The channel stays silent until the administrator assigns it a role.
    #[serde(default)]
    pub require_role: bool,
}

pub struct ConnectorChannel {
    name: String,
    settings: RwLock<ChannelSettings>,
    key_lookup: Arc<dyn ConnectorKeyLookup>,
    receiver: RwLock<Option<Arc<dyn ChannelReceiver>>>,
    notify: RwLock<Option<TypingNotify>>,
    http: reqwest::Client,
}

impl ConnectorChannel {
    pub fn new(
        name: impl Into<String>,
        settings: ChannelSettings,
        key_lookup: Arc<dyn ConnectorKeyLookup>,
    ) -> anyhow::Result<Self> {
        // IMPORTANT: `.no_proxy()` bypasses ambient proxy env vars so callbacks to internal
        // Docker services like `http://zalo:8089` never traverse `HTTP_PROXY`.
        let http = reqwest::Client::builder().no_proxy().build()?;
        Ok(Self {
            name: name.into(),
            settings: RwLock::new(settings),
            key_lookup,
            receiver: RwLock::new(None),
            notify: RwLock::new(None),
            http,
        })
    }

    pub fn settings_snapshot(&self) -> ChannelSettings {
        self.settings
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn update_settings(&self, settings: ChannelSettings) {
        *self.settings.write().unwrap_or_else(|e| e.into_inner()) = settings;
    }

    pub fn listening(&self) -> bool {
        self.receiver
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// Forwards an inbound message pushed by the connector to the channel hub's receiver.
    pub async fn handle_inbound(&self, inbound: InboundMessage) -> Result<(), ChannelInboundError> {
        let receiver = self
            .receiver
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(receiver) = receiver else {
            return Err(ChannelInboundError::NotStarted(self.name.clone()));
        };
        receiver.receive(inbound).await?;
        Ok(())
    }

    /// Notifies the channel hub that a user is typing in `conversation_id`.
    pub fn handle_typing(&self, conversation_id: String) {
        let cb = self
            .notify
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(notify) = cb {
            notify(conversation_id);
        }
    }

    /// Sends a signed JSON `POST` request to a connector callback route (e.g. `/groups`, `/send`)
    /// and returns the parsed JSON response on HTTP 200.
    pub async fn query_connector(
        &self,
        route: &str,
        payload: &Value,
    ) -> Result<Value, ChannelSendError> {
        let settings = self.settings_snapshot();
        let Some(key) = self.key_lookup.key(&settings.connector).await else {
            return Err(ChannelSendError::permanent(
                "the connector's key is revoked",
            ));
        };

        let body = serde_json::to_vec(payload).map_err(|err| {
            ChannelSendError::permanent(format!("failed to serialize connector payload: {err}"))
        })?;

        let response = self
            .post(&settings, route, &key, body, SEND_TIMEOUT_S)
            .await?;
        let status = response.status();
        if status.as_u16() == 200 {
            return response.json::<Value>().await.map_err(|err| {
                ChannelSendError::permanent(format!("invalid JSON response from connector: {err}"))
            });
        }

        Err(response_to_send_error(status, response).await)
    }

    /// Sends a proactive outbound message via `POST /send` using a caller-supplied `delivery_id`
    /// so repeated proactive deliveries on the same day are not deduplicated by content hash.
    pub async fn send_proactive_message(
        &self,
        delivery_id: &str,
        conversation_id: &str,
        text: &str,
        metadata: BTreeMap<String, String>,
    ) -> Result<Value, ChannelSendError> {
        let payload = json!({
            "delivery_id": delivery_id,
            "channel": self.name,
            "conversation_id": conversation_id,
            "user_id": Value::Null,
            "reply_to": Value::Null,
            "text": text,
            "metadata": metadata,
        });
        self.query_connector("/send", &payload).await
    }

    /// Sends a proactive outbound message with file attachments via `POST /send-attachment`.
    pub async fn send_proactive_attachments(
        &self,
        delivery_id: &str,
        conversation_id: &str,
        text: &str,
        attachments: &[Value],
        metadata: BTreeMap<String, String>,
    ) -> Result<Value, ChannelSendError> {
        let settings = self.settings_snapshot();
        let Some(key) = self.key_lookup.key(&settings.connector).await else {
            return Err(ChannelSendError::permanent(
                "the connector's key is revoked",
            ));
        };

        let payload = json!({
            "delivery_id": delivery_id,
            "channel": self.name,
            "conversation_id": conversation_id,
            "text": text,
            "attachments": attachments,
            "metadata": metadata,
        });
        let body = serde_json::to_vec(&payload).map_err(|err| {
            ChannelSendError::permanent(format!("failed to serialize connector payload: {err}"))
        })?;

        let response = self
            .post(
                &settings,
                "/send-attachment",
                &key,
                body,
                SEND_ATTACHMENT_TIMEOUT_S,
            )
            .await?;
        let status = response.status();
        if status.as_u16() == 200 {
            return response.json::<Value>().await.map_err(|err| {
                ChannelSendError::permanent(format!("invalid JSON response from connector: {err}"))
            });
        }

        Err(response_to_send_error(status, response).await)
    }

    /// Refuses the reply of a turn whose channel (`channel`: this one or its `ops-*` channel) lost
    /// its role meanwhile. Permanent, so the hub does not retry it.
    pub(super) fn check_may_reply(&self, channel: &str) -> Result<(), ChannelSendError> {
        match self.key_lookup.may_reply(channel) {
            Ok(true) => Ok(()),
            Ok(false) => Err(ChannelSendError::permanent(
                "the role assigned to the channel does not allow this reply",
            )),
            Err(err) => Err(ChannelSendError::retryable(err.to_string(), Some(3.0))),
        }
    }

    /// Hands one reply to the connector. Callers check `check_may_reply` for their own channel.
    pub(super) async fn deliver(&self, message: OutboundMessage) -> Result<(), ChannelSendError> {
        let settings = self.settings_snapshot();
        let Some(key) = self.key_lookup.key(&settings.connector).await else {
            return Err(ChannelSendError::permanent(
                "the connector's key is revoked",
            ));
        };

        let payload = json!({
            "delivery_id": delivery_id(&self.name, &message),
            "channel": self.name,
            "conversation_id": message.conversation_id,
            "user_id": message.user_id,
            "reply_to": message.reply_to,
            "text": message.text,
            "metadata": message.metadata,
        });
        let body = serde_json::to_vec(&payload)
            .map_err(|err| ChannelSendError::permanent(format!("failed to serialize send payload: {err}")))?;

        let response = self
            .post(&settings, "/send", &key, body, SEND_TIMEOUT_S)
            .await?;
        let status = response.status();
        if status.as_u16() == 200 {
            return Ok(());
        }

        Err(response_to_send_error(status, response).await)
    }

    async fn post(
        &self,
        settings: &ChannelSettings,
        route: &str,
        key: &str,
        body: Vec<u8>,
        timeout_s: u64,
    ) -> Result<reqwest::Response, ChannelSendError> {
        let url = format!("{}{route}", settings.callback_url.trim_end_matches('/'));
        let parsed = reqwest::Url::parse(&url)
            .map_err(|err| ChannelSendError::permanent(format!("invalid callback_url: {err}")))?;
        let path = parsed.path();
        let headers = signed_headers(key, &settings.connector, "POST", path, &body);

        let mut req = self
            .http
            .post(parsed)
            .timeout(Duration::from_secs(timeout_s))
            .header("Content-Type", "application/json");
        for (h_name, h_val) in headers {
            req = req.header(h_name, h_val);
        }

        req.body(body)
            .send()
            .await
            .map_err(|err| ChannelSendError::retryable(format!("HTTP error reaching the connector: {err}"), None))
    }
}

#[async_trait]
impl ChannelAdapter for ConnectorChannel {
    fn name(&self) -> &str {
        &self.name
    }

    fn capabilities(&self) -> ChannelCapabilities {
        // `max_text_chars: None`: the hub hands over the whole reply once; the connector splits
        // it for its platform per `docs/CONNECTOR-PROTOCOL.md` section 4.
        let settings = self.settings_snapshot();
        ChannelCapabilities {
            max_text_chars: None,
            markdown: settings.markdown,
            streaming: false,
        }
    }

    async fn start(&self, receiver: Arc<dyn ChannelReceiver>) -> anyhow::Result<()> {
        *self.receiver.write().unwrap_or_else(|e| e.into_inner()) = Some(receiver);
        Ok(())
    }

    async fn stop(&self) -> anyhow::Result<()> {
        *self.receiver.write().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }

    async fn send(&self, message: OutboundMessage) -> Result<(), ChannelSendError> {
        self.check_may_reply(&self.name)?;
        self.deliver(message).await
    }

    async fn typing(
        &self,
        conversation_id: &str,
        metadata: &BTreeMap<String, String>,
    ) -> anyhow::Result<()> {
        let settings = self.settings_snapshot();
        let Some(key) = self.key_lookup.key(&settings.connector).await else {
            return Ok(());
        };
        let payload = json!({
            "channel": self.name,
            "conversation_id": conversation_id,
            "metadata": metadata,
        });
        let Ok(body) = serde_json::to_vec(&payload) else {
            return Ok(());
        };
        if self
            .post(&settings, "/typing", &key, body, TYPING_TIMEOUT_S)
            .await
            .is_err()
        {
            debug!(
                connector = %settings.connector,
                channel = %self.name,
                "connector did not take a typing signal"
            );
        }
        Ok(())
    }

    fn set_typing_notify(&self, notify: TypingNotify) {
        *self.notify.write().unwrap_or_else(|e| e.into_inner()) = Some(notify);
    }

    fn listens_to(&self, _conversation_id: &str, metadata: &BTreeMap<String, String>) -> bool {
        metadata.get("observe").is_some_and(|v| v == "1")
    }
}

async fn response_to_send_error(
    status: reqwest::StatusCode,
    response: reqwest::Response,
) -> ChannelSendError {
    let detail = parse_error_body(response).await;
    let raw_text = detail
        .get("error")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
    let text: String = raw_text.chars().take(MAX_ERROR_CHARS).collect();

    let code = status.as_u16();
    let retryable = code == 429
        || code == 503
        || (code >= 500 && detail.get("retryable").and_then(|v| v.as_bool()) != Some(false));
    let retry_after_s = if retryable {
        detail.get("retry_after_s").and_then(|v| v.as_f64())
    } else {
        None
    };

    if retryable {
        ChannelSendError::retryable(text, retry_after_s)
    } else {
        ChannelSendError::permanent(text)
    }
}

async fn parse_error_body(response: reqwest::Response) -> Map<String, Value> {
    match response.json::<Value>().await {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// Computes a deterministic delivery ID across retries for one part of one reply.
pub fn delivery_id(channel: &str, message: &OutboundMessage) -> String {
    if let Some(reply_to) = message.reply_to.as_deref().filter(|s| !s.is_empty()) {
        return format!("{channel}:{reply_to}:{}", message.part);
    }
    let mut hasher = Sha256::new();
    hasher.update(format!("{}\n{}", message.conversation_id, message.text).as_bytes());
    let digest = hex::encode(hasher.finalize());
    format!("{channel}:#{}:{}", &digest[..32], message.part)
}
