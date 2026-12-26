//! Zalo connector channels: [`ZaloBotChannel`], [`ZaloPersonalChannel`], [`ZaloOaChannel`],
//! and the unified [`Channel`] enum.

pub mod bot_channel;
pub mod oa_channel;
pub mod personal_channel;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use zalo_bridge_api::BridgeClient;
use zalo_domain::{
    AccountConfig, ChannelCapabilities, ChannelSendError, InboundMessage, ObservedMessage,
    OutboundMessage, ZaloInbound,
};

pub use bot_channel::{
    BotClientFactoryFn, ZaloBotChannel, ZaloBotChannelConfig, DEFAULT_BACKOFF_S,
    DEFAULT_POLL_TIMEOUT_S, WEBHOOK_SECRET_HEADER,
};
pub use oa_channel::{OaWebhookError, ZaloOaChannel, ZaloOaChannelConfig};
pub use personal_channel::{
    ZaloPersonalChannel, ZaloPersonalChannelConfig, ECHO_WAIT_S, MAX_TEXT_CHARS, QUOTE,
    SENT_REMEMBERED,
};

/// Boxed `Send` future used across channel callback traits.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Callback receiving normalized inbound messages accepted for an agent turn.
pub type ReceiveFn = Arc<dyn Fn(InboundMessage) -> BoxFuture<'static, ()> + Send + Sync>;

/// Callback notified whenever an inbound message from another user is heard.
pub type HeardFn = Arc<dyn Fn(ZaloInbound) -> BoxFuture<'static, ()> + Send + Sync>;

/// Callback notified of observed messages in watched chats.
pub type ObserveFn = Arc<dyn Fn(ObservedMessage) -> BoxFuture<'static, ()> + Send + Sync>;

/// Callback telling whether an OA message (account ID, message ID) was already handed over.
pub type OaSeenFn =
    Arc<dyn Fn(String, String) -> BoxFuture<'static, Result<bool, String>> + Send + Sync>;

/// One OA message with everything the agent gets of it.
#[derive(Debug, Clone)]
pub struct OaHandover {
    pub account_id: String,
    pub message_id: String,
    pub observed: Option<ObservedMessage>,
    pub inbound: Option<InboundMessage>,
}

/// Callback storing an [`OaHandover`] and marking its message as seen, both or neither.
/// `Ok(false)` means the message had been handed over before.
pub type OaAcceptFn =
    Arc<dyn Fn(OaHandover) -> BoxFuture<'static, Result<bool, String>> + Send + Sync>;

/// Callback archiving media from inbound messages in watched chats.
pub type ArchiveFn = Arc<dyn Fn(ZaloInbound) -> BoxFuture<'static, ()> + Send + Sync>;

/// Callback loading the stored secret/credential JSON for an account ID.
pub type SecretLoaderFn = Arc<dyn Fn(String) -> BoxFuture<'static, Option<String>> + Send + Sync>;

/// Callback returning the current running [`BridgeClient`], if any.
pub type BridgeGetterFn = Arc<dyn Fn() -> Option<BridgeClient> + Send + Sync>;

/// Callback notified with a `thread_id` when a 1:1 counterpart is typing.
pub type TypingNotifyFn = Arc<dyn Fn(String) + Send + Sync>;

/// Canonical channel name for an account ID (`zalo-{account_id}`).
pub fn channel_name(account_id: &str) -> String {
    format!("zalo-{account_id}")
}

/// Unified channel handle wrapping a Zalo Bot, Zalo Personal, or Zalo OA channel.
#[derive(Debug, Clone)]
pub enum Channel {
    Bot(Arc<ZaloBotChannel>),
    Personal(Arc<ZaloPersonalChannel>),
    Oa(Arc<ZaloOaChannel>),
}

impl Channel {
    pub fn name(&self) -> &str {
        match self {
            Self::Bot(ch) => ch.name(),
            Self::Personal(ch) => ch.name(),
            Self::Oa(ch) => ch.name(),
        }
    }

    pub fn account(&self) -> AccountConfig {
        match self {
            Self::Bot(ch) => ch.account(),
            Self::Personal(ch) => ch.account(),
            Self::Oa(ch) => ch.account(),
        }
    }

    pub fn set_account(&self, account: AccountConfig) {
        match self {
            Self::Bot(ch) => ch.set_account(account),
            Self::Personal(ch) => ch.set_account(account),
            Self::Oa(ch) => ch.set_account(account),
        }
    }

    pub fn capabilities(&self) -> ChannelCapabilities {
        match self {
            Self::Bot(ch) => ch.capabilities(),
            Self::Personal(ch) => ch.capabilities(),
            Self::Oa(ch) => ch.capabilities(),
        }
    }

    pub fn listening(&self) -> bool {
        match self {
            Self::Bot(ch) => ch.listening(),
            Self::Personal(ch) => ch.listening(),
            Self::Oa(ch) => ch.listening(),
        }
    }

    pub async fn start(&self, receive: ReceiveFn) -> Result<(), String> {
        match self {
            Self::Bot(ch) => ch.start(receive).await,
            Self::Personal(ch) => ch.start(receive).await,
            // An OA hands its messages over through its own `accept` callback.
            Self::Oa(ch) => ch.start().await,
        }
    }

    pub async fn stop(&self) {
        match self {
            Self::Bot(ch) => ch.stop().await,
            Self::Personal(ch) => ch.stop().await,
            Self::Oa(ch) => ch.stop().await,
        }
    }

    pub fn prepare(&self, text: &str) -> Option<String> {
        match self {
            Self::Bot(ch) => ch.prepare(text),
            Self::Personal(ch) => ch.prepare(text),
            Self::Oa(ch) => ch.prepare(text),
        }
    }

    pub async fn send(&self, message: &OutboundMessage) -> Result<(), ChannelSendError> {
        match self {
            Self::Bot(ch) => ch.send(message).await,
            Self::Personal(ch) => ch.send(message).await,
            Self::Oa(ch) => ch.send(message).await,
        }
    }

    pub async fn typing(
        &self,
        conversation_id: &str,
        metadata: &HashMap<String, String>,
    ) -> Result<(), String> {
        match self {
            Self::Bot(ch) => ch.typing(conversation_id, metadata).await,
            Self::Personal(ch) => ch.typing(conversation_id, metadata).await,
            Self::Oa(ch) => ch.typing(conversation_id, metadata).await,
        }
    }

    pub fn as_bot(&self) -> Option<&Arc<ZaloBotChannel>> {
        match self {
            Self::Bot(ch) => Some(ch),
            Self::Personal(_) | Self::Oa(_) => None,
        }
    }

    pub fn as_personal(&self) -> Option<&Arc<ZaloPersonalChannel>> {
        match self {
            Self::Personal(ch) => Some(ch),
            Self::Bot(_) | Self::Oa(_) => None,
        }
    }

    pub fn as_oa(&self) -> Option<&Arc<ZaloOaChannel>> {
        match self {
            Self::Oa(ch) => Some(ch),
            Self::Bot(_) | Self::Personal(_) => None,
        }
    }
}
