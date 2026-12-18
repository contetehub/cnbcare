//! The `connectors` plugin: HMAC-SHA256 signed HTTP connector protocol
//! (`docs/CONNECTOR-PROTOCOL.md`) bridging external channel adapters with the agent channel hub.

pub mod channel;
pub mod plugin;
pub mod routes;
pub mod signing;
#[cfg(feature = "zalo-tools")]
pub mod tools;
#[cfg(feature = "zalo-tools")]
pub mod zalo_actions_admin;
#[cfg(feature = "zalo-tools")]
pub mod zalo_actions_core;
#[cfg(feature = "zalo-tools")]
pub mod zalo_actions_social;

use std::sync::Arc;

use agent_proto::{AgentPlugin, PluginBackgroundJob, PluginBundle, PluginContext};
use async_trait::async_trait;

pub use channel::{ChannelInboundError, ChannelSettings, ConnectorChannel, ConnectorKeyLookup};
pub use plugin::{
    is_valid_connector_name, owns_channel, ChannelRulesSection, ChannelSummary, ChannelToolsHook,
    ConnectorError, ConnectorSummary, ConnectorsState, RestoreChannelsJob,
};

/// Pure-Rust `connectors` plugin implementing `agent_proto::AgentPlugin`.
#[derive(Debug, Default, Clone, Copy)]
pub struct ConnectorsPlugin;

impl ConnectorsPlugin {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl AgentPlugin for ConnectorsPlugin {
    fn name(&self) -> &str {
        "connectors"
    }

    async fn register(&self, ctx: PluginContext) -> anyhow::Result<PluginBundle> {
        let services = ctx.services.clone();
        let state = Arc::new(ConnectorsState::new(ctx));
        services.provide_raw(plugin::CONNECTORS_STATE_SERVICE, Arc::new(state.clone()));

        let mut bundle = PluginBundle::default();
        bundle.admin_routes = Some(routes::connector_admin_routes(state.clone()));
        bundle.hook_routes = Some(routes::connector_hook_routes(state.clone()));
        #[cfg(feature = "zalo-tools")]
        bundle.tools.extend(tools::connector_tools(state.clone()));
        bundle
            .turn_sections
            .push(Arc::new(ChannelRulesSection::new(state.clone())));
        bundle
            .pre_tool_hooks
            .push(Arc::new(ChannelToolsHook::new(state.clone())));
        bundle.background_jobs.push(PluginBackgroundJob {
            plugin: self.name().to_string(),
            name: "restore".to_string(),
            runner: Arc::new(RestoreChannelsJob::new(state)),
        });
        Ok(bundle)
    }
}
