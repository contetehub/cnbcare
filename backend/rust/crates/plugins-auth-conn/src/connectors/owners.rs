//! Owner channels (`ops-<base channel>`): a private message from a listed owner to a connector
//! channel is moved by code onto its own channel, served by the operations staff (L4, L7 (e)).
//!
//! - [`OpsOwner`]: one row of the owner list (dashboard only, empty by default = off).
//! - [`is_owner_dm`]: pure check that an inbound message is a private (non-group, non-observe)
//!   message from a listed owner of that base channel.
//! - [`OwnerChannel`]: a `ChannelAdapter` named `ops-<base>` wrapping the base
//!   [`ConnectorChannel`]: sending, typing and capabilities go straight to the base channel (the
//!   connector keeps seeing its own channel name); the hub receiver is its own, so the owner's
//!   session stays apart from the front-desk session of the same person.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, RwLock};

use agent_proto::{
    valid_channel_name, ChannelAdapter, ChannelCapabilities, ChannelReceiver, ChannelSendError,
    InboundMessage, OutboundMessage, TypingNotify, THREAD_TYPE,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::connectors::channel::{ChannelInboundError, ConnectorChannel};

/// Channel-name prefix of every owner channel. No connector may own a channel of this family
/// (`"ops"` and `ops-*` are reserved connector names).
pub const OPS_CHANNEL_PREFIX: &str = "ops-";
/// Storage key (plugin `connectors` store) of the owner list: `{ "owners": [...] }`.
pub const OPS_OWNERS_KEY: &str = "ops:owners";
pub const MAX_OPS_OWNERS: usize = 20;
pub const MAX_OWNER_USER_ID_CHARS: usize = 128;
pub const MAX_OWNER_LABEL_CHARS: usize = 60;
/// Same bound as `valid_channel_name`: `ops-<channel>` must stay a valid channel name.
const MAX_CHANNEL_NAME_BYTES: usize = 64;

const THREAD_USER: &str = "user";
const OBSERVE: &str = "observe";

/// One owner: the base connector channel and the platform user id allowed to command it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpsOwner {
    pub channel: String,
    pub user_id: String,
    #[serde(default)]
    pub label: String,
}

/// `ops-<base>`.
pub fn ops_channel_name(base: &str) -> String {
    format!("{OPS_CHANNEL_PREFIX}{base}")
}

/// Trims every field (ids are compared exactly afterwards).
pub fn normalize_owners(owners: Vec<OpsOwner>) -> Vec<OpsOwner> {
    owners
        .into_iter()
        .map(|o| OpsOwner {
            channel: o.channel.trim().to_string(),
            user_id: o.user_id.trim().to_string(),
            label: o.label.trim().to_string(),
        })
        .collect()
}

/// Checks a whole owner list; `Err(detail)` is answered as 422.
pub fn validate_owners(owners: &[OpsOwner]) -> Result<(), String> {
    if owners.len() > MAX_OPS_OWNERS {
        return Err(format!("Tối đa {MAX_OPS_OWNERS} dòng chủ."));
    }
    let mut seen: HashSet<(&str, &str)> = HashSet::new();
    for o in owners {
        if !valid_channel_name(&o.channel)
            || o.channel.starts_with(OPS_CHANNEL_PREFIX)
            || OPS_CHANNEL_PREFIX.len() + o.channel.len() > MAX_CHANNEL_NAME_BYTES
        {
            return Err(format!("Tên kênh không hợp lệ: {}", o.channel));
        }
        let uid_chars = o.user_id.chars().count();
        if uid_chars == 0 || uid_chars > MAX_OWNER_USER_ID_CHARS {
            return Err(format!(
                "Mã người dùng phải có 1 đến {MAX_OWNER_USER_ID_CHARS} ký tự."
            ));
        }
        if o.label.chars().count() > MAX_OWNER_LABEL_CHARS {
            return Err(format!("Ghi chú tối đa {MAX_OWNER_LABEL_CHARS} ký tự."));
        }
        if !seen.insert((o.channel.as_str(), o.user_id.as_str())) {
            return Err(format!(
                "Dòng trùng: kênh {} với mã người dùng {}.",
                o.channel, o.user_id
            ));
        }
    }
    Ok(())
}

/// Whether `(base, user_id)` is a listed owner.
pub fn is_owner(owners: &[OpsOwner], base: &str, user_id: &str) -> bool {
    !user_id.is_empty() && owners.iter().any(|o| o.channel == base && o.user_id == user_id)
}

/// A private message from a listed owner of the base channel `base`. All four must hold:
/// 1. `metadata["thread_type"] == "user"` (missing key: not applied);
/// 2. `conversation_id == user_id` (a 1:1 thread is keyed by the peer's id, checked in the Zalo
///    connector: zca-js `UserMessage.threadId = uidFrom` for messages from others);
/// 3. `metadata["observe"] != "1"`;
/// 4. `(base, user_id)` is in the owner list.
///
/// `user_id` comes only from the signed body of the connector owning `base`; display names are
/// never compared.
pub fn is_owner_dm(owners: &[OpsOwner], base: &str, msg: &InboundMessage) -> bool {
    msg.metadata.get(THREAD_TYPE).map(String::as_str) == Some(THREAD_USER)
        && !msg.user_id.is_empty()
        && msg.conversation_id == msg.user_id
        && msg.metadata.get(OBSERVE).map(String::as_str) != Some("1")
        && is_owner(owners, base, &msg.user_id)
}

/// The `ops-<base>` channel adapter of one base connector channel.
pub struct OwnerChannel {
    name: String,
    base: Arc<ConnectorChannel>,
    receiver: RwLock<Option<Arc<dyn ChannelReceiver>>>,
    notify: RwLock<Option<TypingNotify>>,
}

impl OwnerChannel {
    pub fn new(base: Arc<ConnectorChannel>) -> Self {
        Self {
            name: ops_channel_name(base.name()),
            base,
            receiver: RwLock::new(None),
            notify: RwLock::new(None),
        }
    }

    /// The wrapped base connector channel (where every outbound message goes).
    pub fn base(&self) -> &Arc<ConnectorChannel> {
        &self.base
    }

    pub fn listening(&self) -> bool {
        self.receiver
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// Hands an owner's private message to this channel's hub receiver.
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

    /// Notifies the hub that the owner is typing in `conversation_id` on this channel.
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
}

#[async_trait]
impl ChannelAdapter for OwnerChannel {
    fn name(&self) -> &str {
        &self.name
    }

    fn capabilities(&self) -> ChannelCapabilities {
        self.base.capabilities()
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
        self.base.check_may_reply(&self.name)?;
        self.base.deliver(message).await
    }

    async fn typing(
        &self,
        conversation_id: &str,
        metadata: &BTreeMap<String, String>,
    ) -> anyhow::Result<()> {
        self.base.typing(conversation_id, metadata).await
    }

    fn set_typing_notify(&self, notify: TypingNotify) {
        *self.notify.write().unwrap_or_else(|e| e.into_inner()) = Some(notify);
    }

    fn listens_to(&self, conversation_id: &str, metadata: &BTreeMap<String, String>) -> bool {
        self.base.listens_to(conversation_id, metadata)
    }
}
