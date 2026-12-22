//! The `zalo_tools` plugin: exposes the 6 Zalo tools (`super::tools::ZALO_TOOL_NAMES`) and
//! their channel guard (`ChannelToolsHook`) on top of the shared `ConnectorsState` published
//! by the `connectors` plugin, which stays channel-only.

use std::sync::Arc;

use agent_proto::{AgentPlugin, PluginBundle, PluginContext};
use async_trait::async_trait;

use super::{ChannelToolsHook, ConnectorsState};

/// Pure-Rust `zalo_tools` plugin implementing `agent_proto::AgentPlugin`.
#[derive(Debug, Default, Clone, Copy)]
pub struct ZaloToolsPlugin;

impl ZaloToolsPlugin {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl AgentPlugin for ZaloToolsPlugin {
    fn name(&self) -> &str {
        "zalo_tools"
    }

    async fn register(&self, ctx: PluginContext) -> anyhow::Result<PluginBundle> {
        let Some(state) = crate::quick_connect::lookup_service::<ConnectorsState>(
            &ctx.services,
            crate::quick_connect::CONNECTORS_STATE_SERVICE,
        ) else {
            anyhow::bail!(
                "plugin `zalo_tools` cần plugin `connectors` đang bật: thêm \"connectors\" vào [plugins] enabled"
            );
        };
        let mut bundle = PluginBundle::default();
        bundle.tools.extend(super::tools::connector_tools(state.clone()));
        bundle
            .pre_tool_hooks
            .push(Arc::new(ChannelToolsHook::new(state)));
        Ok(bundle)
    }
}
