use std::collections::BTreeMap;
use std::fmt;

use hub_proto::{
    ConnectorKind, HubProvider, InboundEvent, ObservedEvent, PemaHubAccount, PemaHubChannelLabel,
    SANDBOX_ACCOUNT_KEY,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const EXPIRY_MARGIN_MS: i64 = 90_000;

/// Saving with `secret` or `verify` at `None` keeps the stored one while the app `id` is unchanged.
#[derive(Clone)]
pub struct ProviderConfig {
    pub provider: HubProvider,
    pub id: String,
    pub origin: String,
    pub auth_url: String,
    pub secret: Option<String>,
    pub verify: Option<String>,
    pub extra: Value,
}

impl fmt::Debug for ProviderConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderConfig")
            .field("provider", &self.provider.as_str())
            .field("id", &self.id)
            .field("origin", &self.origin)
            .field("auth_url", &self.auth_url)
            .field("secret", &masked(&self.secret))
            .field("verify", &masked(&self.verify))
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
pub struct StoredAccount {
    pub account_key: String,
    pub provider: HubProvider,
    pub id: String,
    pub connector: ConnectorKind,
    pub channel_name: String,
    pub name: String,
    pub alias: Option<String>,
    pub token: Option<String>,
    pub refresh: Option<String>,
    /// Unix milliseconds.
    pub expires_at: Option<i64>,
    pub enabled: bool,
    pub require_role: bool,
    /// Unix milliseconds.
    pub connected_at: i64,
    pub meta: Value,
}

impl fmt::Debug for StoredAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredAccount")
            .field("account_key", &self.account_key)
            .field("connector", &self.connector.as_str())
            .field("channel_name", &self.channel_name)
            .field("token", &masked(&self.token))
            .field("refresh", &masked(&self.refresh))
            .field("expires_at", &self.expires_at)
            .field("enabled", &self.enabled)
            .field("require_role", &self.require_role)
            .field("connected_at", &self.connected_at)
            .finish_non_exhaustive()
    }
}

impl StoredAccount {
    pub fn view(&self) -> PemaHubAccount {
        let label = self.label();
        PemaHubAccount {
            p: self.provider,
            id: self.id.clone(),
            name: label.name,
            original_name: Some(label.original_name),
            alias: label.alias,
            expired: self.is_expired(),
        }
    }

    pub fn label(&self) -> PemaHubChannelLabel {
        PemaHubChannelLabel {
            name: self.alias.clone().unwrap_or_else(|| self.name.clone()),
            original_name: self.name.clone(),
            alias: self.alias.clone(),
        }
    }

    pub fn is_sandbox(&self) -> bool {
        self.account_key == SANDBOX_ACCOUNT_KEY
    }

    fn is_expired(&self) -> bool {
        if self.is_sandbox() {
            return false;
        }
        self.token.is_none()
            || (self.refresh.is_none()
                && self
                    .expires_at
                    .is_some_and(|at| at <= hub_proto::now_ms() + EXPIRY_MARGIN_MS))
    }
}

fn masked(secret: &Option<String>) -> &'static str {
    match secret {
        Some(_) => "<set>",
        None => "<none>",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowStats {
    /// Unix milliseconds of the newest customer message.
    pub last_inbound: Option<i64>,
    /// Messages sent at or after `last_inbound`; every sent message when there is none.
    pub sent_since: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptStart {
    Started,
    /// This request id has already been handled.
    Duplicate,
    /// An earlier send in this conversation has no known outcome yet.
    Pending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptOutcome {
    Sent,
    Rejected,
    /// The conversation stays blocked until `resolve_pending`.
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum HookEvent {
    Inbound(InboundEvent),
    Observed(ObservedEvent),
}

impl HookEvent {
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Inbound(_) => "inbound",
            Self::Observed(_) => "observed",
        }
    }

    pub(crate) fn conversation_id(&self) -> &str {
        match self {
            Self::Inbound(event) => &event.conversation_id,
            Self::Observed(event) => &event.conversation_id,
        }
    }
}

#[derive(Debug, Clone)]
pub struct HookJob {
    pub id: i64,
    pub channel: String,
    pub attempts: i32,
    pub event: HookEvent,
}

#[derive(Debug, Clone)]
pub struct NewDelivery {
    pub connector: ConnectorKind,
    pub channel: String,
    pub account_key: String,
    pub conversation_id: String,
    pub delivery_id: String,
    pub user_id: Option<String>,
    pub reply_to: Option<String>,
    pub metadata: BTreeMap<String, String>,
    pub parts: Vec<NewPart>,
}

#[derive(Debug, Clone, Default)]
pub struct NewPart {
    pub text: Option<String>,
    pub media_ref: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Accepted {
    pub parts: usize,
    pub duplicate: bool,
}
