//! One Zalo Bot account as a channel of the agent: long polling or webhook, access filtering,
//! plain-text outgoing sanitization, and delivery through the Zalo Bot API.
//!
//! Ported from `connectors/zalo/src/zalo_connector/bot/channel.py`.

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use rand::rngs::OsRng;
use rand::RngCore;
use serde_json::{Map, Value};
use sha2::Sha256;
use tokio::task::JoinHandle;
use zalo_bot_api::{
    parse_bot_update, send_error_is_retryable, tao_zalo_bot_client, LoiZaloBotApi,
    ParsedBotInbound, ZaloBotClient, ZaloBotUpdate, TRAN_KY_TU_MOT_TIN,
};
use zalo_domain::{
    keeps_chat, should_respond, to_inbound, to_observed, AccountConfig, ChannelCapabilities,
    ChannelSendError, OutboundMessage, ZaloInbound,
};
use zalo_format::lam_sach_theo_cau_hinh;

use crate::{channel_name, HeardFn, ObserveFn, ReceiveFn};

type HmacSha256 = Hmac<Sha256>;

/// Header carrying the webhook secret token registered via `setWebhook`.
pub const WEBHOOK_SECRET_HEADER: &str = "x-bot-api-secret-token";

/// Default long-poll timeout in seconds.
pub const DEFAULT_POLL_TIMEOUT_S: u64 = 30;

/// Default polling error backoff `(first_s, max_s)`.
pub const DEFAULT_BACKOFF_S: (f64, f64) = (2.0, 60.0);

/// Optional custom client factory for building a `ZaloBotClient` from a bot token.
pub type BotClientFactoryFn =
    Arc<dyn Fn(&str) -> Result<ZaloBotClient, LoiZaloBotApi> + Send + Sync>;

/// Construction parameters for [`ZaloBotChannel`].
pub struct ZaloBotChannelConfig {
    pub account: AccountConfig,
    pub token: String,
    pub api_base: Option<String>,
    pub client_factory: Option<BotClientFactoryFn>,
    pub webhook_url: Option<String>,
    pub poll_timeout_s: u64,
    pub backoff_s: (f64, f64),
    pub heard: Option<HeardFn>,
    pub observe: Option<ObserveFn>,
}

impl ZaloBotChannelConfig {
    pub fn new(account: AccountConfig, token: impl Into<String>) -> Self {
        Self {
            account,
            token: token.into(),
            api_base: None,
            client_factory: None,
            webhook_url: None,
            poll_timeout_s: DEFAULT_POLL_TIMEOUT_S,
            backoff_s: DEFAULT_BACKOFF_S,
            heard: None,
            observe: None,
        }
    }
}

struct BotInner {
    name: String,
    account: RwLock<AccountConfig>,
    capabilities: ChannelCapabilities,
    bot_name: RwLock<String>,
    listening: AtomicBool,
    token: String,
    api_base: Option<String>,
    client_factory: Option<BotClientFactoryFn>,
    webhook_url: Option<String>,
    poll_timeout_s: u64,
    backoff_s: (f64, f64),
    heard: Option<HeardFn>,
    observe: Option<ObserveFn>,
    client: RwLock<Option<ZaloBotClient>>,
    receive: RwLock<Option<ReceiveFn>>,
    poller: Mutex<Option<JoinHandle<()>>>,
    webhook_secret: RwLock<Option<String>>,
}

/// Thread-safe Zalo Bot channel supporting webhook and long-polling modes.
pub struct ZaloBotChannel {
    inner: Arc<BotInner>,
}

impl fmt::Debug for ZaloBotChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ZaloBotChannel")
            .field("name", &self.inner.name)
            .field("bot_name", &self.bot_name())
            .field("listening", &self.listening())
            .field("webhook_mode", &self.webhook_mode())
            .finish()
    }
}

impl ZaloBotChannel {
    pub fn new(config: ZaloBotChannelConfig) -> Self {
        let name = channel_name(&config.account.id);
        let capabilities = ChannelCapabilities {
            max_text_chars: Some(TRAN_KY_TU_MOT_TIN),
            markdown: false,
            streaming: false,
        };
        let inner = BotInner {
            name,
            account: RwLock::new(config.account),
            capabilities,
            bot_name: RwLock::new(String::new()),
            listening: AtomicBool::new(false),
            token: config.token,
            api_base: config.api_base,
            client_factory: config.client_factory,
            webhook_url: config.webhook_url,
            poll_timeout_s: config.poll_timeout_s,
            backoff_s: config.backoff_s,
            heard: config.heard,
            observe: config.observe,
            client: RwLock::new(None),
            receive: RwLock::new(None),
            poller: Mutex::new(None),
            webhook_secret: RwLock::new(None),
        };
        Self {
            inner: Arc::new(inner),
        }
    }

    pub fn name(&self) -> &str {
        &self.inner.name
    }

    pub fn account(&self) -> AccountConfig {
        self.inner.account.read().unwrap().clone()
    }

    /// Hot-updates the account settings without restarting the channel.
    pub fn set_account(&self, account: AccountConfig) {
        *self.inner.account.write().unwrap() = account;
    }

    pub fn capabilities(&self) -> ChannelCapabilities {
        self.inner.capabilities
    }

    pub fn bot_name(&self) -> String {
        self.inner.bot_name.read().unwrap().clone()
    }

    pub fn listening(&self) -> bool {
        self.inner.listening.load(Ordering::Acquire)
    }

    pub fn webhook_mode(&self) -> bool {
        self.inner.webhook_url.is_some()
    }

    /// Verifies the bot token via `getMe`, configures webhook or long polling, and starts listening.
    pub async fn start(&self, receive: ReceiveFn) -> Result<(), String> {
        let client = match &self.inner.client_factory {
            Some(factory) => factory(&self.inner.token),
            None => tao_zalo_bot_client(&self.inner.token, self.inner.api_base.as_deref(), None),
        }
        .map_err(|err| err.to_string())?;

        let me = client.get_me().await.map_err(|err| err.to_string())?;
        let account_id = self.account().id;

        let new_secret = if let Some(ref webhook_url) = self.inner.webhook_url {
            let secret = generate_webhook_secret();
            client
                .set_webhook(webhook_url, &secret)
                .await
                .map_err(|err| err.to_string())?;
            Some(secret)
        } else {
            // Webhook and getUpdates exclude each other: a leftover webhook blocks polling.
            if let Err(err) = client.delete_webhook().await {
                tracing::info!(
                    "bot {}: deleteWebhook refused ({:?})",
                    account_id,
                    err.ma_loi
                );
            }
            None
        };

        let bot_name = extract_bot_name(&me);

        *self.inner.webhook_secret.write().unwrap() = new_secret;
        *self.inner.client.write().unwrap() = Some(client.clone());
        *self.inner.receive.write().unwrap() = Some(receive);
        *self.inner.bot_name.write().unwrap() = bot_name;
        self.inner.listening.store(true, Ordering::Release);

        if self.inner.webhook_url.is_none() {
            let old_handle = self.inner.poller.lock().unwrap().take();
            if let Some(handle) = old_handle {
                handle.abort();
            }
            let inner = Arc::clone(&self.inner);
            let handle = tokio::spawn(poll_loop(inner, client));
            *self.inner.poller.lock().unwrap() = Some(handle);
        }

        Ok(())
    }

    /// Stops listening, clears the webhook secret, aborts any poller task, and deletes the webhook
    /// when running in webhook mode.
    pub async fn stop(&self) {
        self.inner.listening.store(false, Ordering::Release);
        *self.inner.webhook_secret.write().unwrap() = None;
        *self.inner.receive.write().unwrap() = None;

        let poller = self.inner.poller.lock().unwrap().take();
        if let Some(handle) = poller {
            handle.abort();
            let _ = handle.await;
        }

        let client = self.inner.client.write().unwrap().take();
        if let Some(client) = client {
            if self.inner.webhook_url.is_some() {
                let account_id = self.account().id;
                if let Err(err) = client.delete_webhook().await {
                    tracing::warn!(
                        "bot {}: deleteWebhook failed on stop ({:?})",
                        account_id,
                        err.ma_loi
                    );
                }
            }
        }
    }

    /// Constant-time check of the `x-bot-api-secret-token` header; fails closed when no webhook
    /// secret is active.
    pub fn verify_webhook(&self, headers: &http::HeaderMap) -> bool {
        let secret_guard = self.inner.webhook_secret.read().unwrap();
        let Some(secret) = secret_guard.as_deref().filter(|s| !s.is_empty()) else {
            return false;
        };
        let received = headers
            .get(WEBHOOK_SECRET_HEADER)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        constant_time_eq(received.as_bytes(), secret.as_bytes())
    }

    /// Processes one update from long polling or webhook delivery.
    pub async fn handle(&self, update: ZaloBotUpdate) {
        handle_inner(&self.inner, update).await;
    }

    /// Sanitizes an outgoing reply for plain-text Bot API delivery; returns `None` if blocked.
    pub fn prepare(&self, text: &str) -> Option<String> {
        let cleaned = lam_sach_theo_cau_hinh(text, false);
        let account_id = self.account().id;
        if cleaned.chan {
            tracing::error!(
                "bot {}: a reply that leaks the system prompt was not sent ({} chars)",
                account_id,
                text.chars().count()
            );
            return None;
        }
        if !cleaned.da_sua.is_empty() {
            tracing::info!(
                "bot {}: reply cleaned before sending: {}",
                account_id,
                cleaned.da_sua.join(", ")
            );
        }
        Some(cleaned.text)
    }

    /// Sends one plain-text outbound message via `sendMessage`.
    pub async fn send(&self, message: &OutboundMessage) -> Result<(), ChannelSendError> {
        let client = self
            .inner
            .client
            .read()
            .unwrap()
            .clone()
            .ok_or_else(|| ChannelSendError::retryable("the bot is not running", None))?;

        client
            .send_message(&message.conversation_id, &message.text, None)
            .await
            .map(|_| ())
            .map_err(|err| {
                ChannelSendError::new(err.to_string(), send_error_is_retryable(&err), None)
            })
    }

    /// Sends a `"typing"` chat action when the bot is running and typing indicators are enabled.
    pub async fn typing(
        &self,
        conversation_id: &str,
        _metadata: &HashMap<String, String>,
    ) -> Result<(), String> {
        let client = self.inner.client.read().unwrap().clone();
        if let Some(client) = client {
            if self.account().typing_indicator_enabled {
                client
                    .send_chat_action(conversation_id, "typing")
                    .await
                    .map_err(|err| err.to_string())?;
            }
        }
        Ok(())
    }
}

async fn handle_inner(inner: &BotInner, update: ZaloBotUpdate) {
    if !inner.listening.load(Ordering::Acquire) {
        return;
    }
    let Some(receive) = inner.receive.read().unwrap().clone() else {
        return;
    };
    let account = inner.account.read().unwrap().clone();
    let Some(parsed) = parse_bot_update(&account.id, &update) else {
        tracing::debug!("bot {}: update {} ignored", account.id, update.event_name);
        return;
    };
    let msg = parsed_bot_to_inbound(parsed);

    if let Some(ref heard) = inner.heard {
        if !msg.is_self {
            heard(msg.clone()).await;
        }
    }

    let account = inner.account.read().unwrap().clone();
    let decision = should_respond(&account, &msg);
    let keeps = keeps_chat(&account, &msg.thread_id, msg.is_group);

    if let Some(ref observe) = inner.observe {
        if !msg.is_self && keeps {
            if let Some(observed) = to_observed(&inner.name, &msg, decision.respond) {
                observe(observed).await;
            }
        }
    }

    if !decision.respond {
        tracing::debug!("bot {}: not answered ({})", account.id, decision.reason);
        return;
    }

    receive(to_inbound(&msg, None, keeps)).await;
}

async fn poll_loop(inner: Arc<BotInner>, client: ZaloBotClient) {
    let (first, longest) = inner.backoff_s;
    let first = first.max(0.0);
    let longest = longest.max(first);
    let mut pause = first;
    let poll_timeout_s = inner.poll_timeout_s;

    loop {
        if !inner.listening.load(Ordering::Acquire) {
            break;
        }
        match client.get_updates(poll_timeout_s).await {
            Ok(update) => {
                pause = first;
                let Some(update) = update else {
                    continue;
                };
                handle_inner(&inner, update).await;
            }
            Err(err) => {
                let account_id = inner.account.read().unwrap().id.clone();
                tracing::warn!(
                    "bot {}: {} failed (HTTP {:?}, code {:?}); retrying in {:.0} s",
                    account_id,
                    err.method,
                    err.http_status,
                    err.ma_loi,
                    pause
                );
                tokio::time::sleep(Duration::from_secs_f64(pause)).await;
                pause = (pause * 2.0).min(longest);
            }
        }
    }
}

fn parsed_bot_to_inbound(parsed: ParsedBotInbound) -> ZaloInbound {
    ZaloInbound {
        account_id: parsed.account_id,
        thread_id: parsed.thread_id,
        is_group: parsed.is_group,
        sender_id: parsed.sender_id,
        sender_name: parsed.sender_name,
        message_id: parsed.message_id,
        text: parsed.text,
        image_urls: parsed.image_urls,
        mentions_me: parsed.mentions_me,
        is_self: false,
        raw: Map::new(),
    }
}

fn generate_webhook_secret() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    const COMPARE_KEY: &[u8] = b"zalo-bot-webhook-secret-compare";
    let mut mac_a =
        HmacSha256::new_from_slice(COMPARE_KEY).expect("HMAC-SHA256 accepts keys of any length");
    mac_a.update(a);
    let tag_a = mac_a.finalize().into_bytes();

    let mut mac_b =
        HmacSha256::new_from_slice(COMPARE_KEY).expect("HMAC-SHA256 accepts keys of any length");
    mac_b.update(b);
    mac_b.verify_slice(&tag_a).is_ok()
}

fn extract_bot_name(me: &Value) -> String {
    let from_field = |key: &str| -> Option<String> {
        match me.get(key) {
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            Some(Value::Number(n)) => Some(n.to_string()),
            _ => None,
        }
    };
    from_field("display_name")
        .or_else(|| from_field("account_name"))
        .unwrap_or_default()
}
