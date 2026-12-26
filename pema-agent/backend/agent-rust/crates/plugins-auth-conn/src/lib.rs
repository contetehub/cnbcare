#![recursion_limit = "512"]
//! Built-in authentication (`web`) and external connector (`connectors`) plugins
//! for the pure-Rust CNB Agent runtime.

pub mod connectors;
pub mod quick_connect;
pub mod send_guard;
pub mod web;

pub use connectors::{
    ChannelSettings, ChannelSummary, ConnectorChannel, ConnectorError, ConnectorSummary,
    ConnectorsPlugin, ConnectorsState, SocialToolsPlugin, ZaloToolsPlugin,
};
pub use quick_connect::{
    ChannelMode, QuickConnectError, QuickConnectPolicy, QuickConnectStore, SecurityEvent,
};
pub use send_guard::{
    ApprovedDraft, DraftStatus, DraftView, LedgerView, NewDraft, Recipient, RecipientKind,
    RecipientTotal, SendGuard, SendGuardConfig, SendGuardError, SendLogEntry, SendOutcome,
    SendPermit, SendRequest, SendSource, SendStatus, UsageToday,
};
pub use web::{ApiKey, Directory, User, WebAuthenticator, WebPlugin};
