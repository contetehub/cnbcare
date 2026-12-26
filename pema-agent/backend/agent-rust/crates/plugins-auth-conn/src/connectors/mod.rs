//! The `connectors` plugin: signed HTTP protocol (`docs/CONNECTOR-PROTOCOL.md`) bridging
//! external chat connectors (Zalo, Facebook, Telegram, ...) with the agent channel hub.

pub mod assignments;
pub mod channel;
pub mod owners;
pub mod plugin;
pub mod routes;
pub mod signing;
pub mod social_tools;
pub mod tools;
pub mod zalo_actions_admin;
pub mod zalo_actions_core;
pub mod zalo_actions_social;
pub mod zalo_tools;

use std::sync::Arc;

use agent_proto::{AgentPlugin, PluginBackgroundJob, PluginBundle, PluginContext};
use async_trait::async_trait;

pub use assignments::{Assignment, AssignmentView, ChannelMode, RoleOption};
pub use channel::{ChannelInboundError, ChannelSettings, ConnectorChannel, ConnectorKeyLookup};
pub use owners::{is_owner_dm, OpsOwner, OwnerChannel, OPS_CHANNEL_PREFIX};
pub use plugin::{
    is_valid_connector_name, owns_channel, ChannelDisabledToolsHook, ChannelRulesSection,
    ChannelSummary, ChannelToolsHook, ConnectorError, ConnectorSummary, ConnectorsState,
    OpsChannelOption, RestoreChannelsJob,
};
pub use social_tools::SocialToolsPlugin;
pub use zalo_tools::ZaloToolsPlugin;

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
        // Owner list (RAM copy); `ops-*` channels register as their base channels come up.
        state.load_ops_owners().await;
        state.load_assignments().await;
        services.provide_channel_policy(state.clone());
        services.provide_raw(
            crate::quick_connect::CONNECTORS_STATE_SERVICE,
            Arc::new(state.clone()),
        );

        let mut bundle = PluginBundle::default();
        bundle.admin_routes = Some(routes::connector_admin_routes(state.clone()));
        bundle.hook_routes = Some(routes::connector_hook_routes(state.clone()));
        bundle
            .turn_sections
            .push(Arc::new(ChannelRulesSection::new(state.clone())));
        // Channel-only: the per-channel `disabled_tools` switch. The Zalo tool guard
        // (`ChannelToolsHook`) is registered by the `zalo_tools` plugin (L7).
        bundle
            .pre_tool_hooks
            .push(Arc::new(ChannelDisabledToolsHook::new(state.clone())));
        bundle.background_jobs.push(PluginBackgroundJob {
            plugin: self.name().to_string(),
            name: "restore".to_string(),
            runner: Arc::new(RestoreChannelsJob::new(state)),
        });
        Ok(bundle)
    }
}
