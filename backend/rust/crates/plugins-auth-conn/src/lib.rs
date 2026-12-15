//! Built-in authentication (`web`) and external connector (`connectors`) plugins
//! for the pure-Rust Contete Agent runtime.

pub mod connectors;
pub mod web;

pub use connectors::{
    ChannelSettings, ChannelSummary, ConnectorChannel, ConnectorError, ConnectorSummary,
    ConnectorsPlugin, ConnectorsState,
};
pub use web::{ApiKey, Directory, User, WebAuthenticator, WebPlugin};
