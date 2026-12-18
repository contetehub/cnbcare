#![recursion_limit = "512"]
//! Built-in external connector (`connectors`), optional Quick Connect (`zalo-tools`),
//! and optional authentication (`web-admin`) plugins for the pure-Rust CNB Agent runtime.

pub mod connectors;
#[cfg(feature = "zalo-tools")]
pub mod quick_connect;
#[cfg(feature = "web-admin")]
pub mod web;

pub use connectors::{
    ChannelSettings, ChannelSummary, ConnectorChannel, ConnectorError, ConnectorSummary,
    ConnectorsPlugin, ConnectorsState,
};
#[cfg(feature = "zalo-tools")]
pub use quick_connect::{
    ChannelMode, QuickConnectError, QuickConnectPolicy, QuickConnectStore, SecurityEvent,
};
#[cfg(feature = "web-admin")]
pub use web::{ApiKey, Directory, User, WebAuthenticator, WebPlugin};
