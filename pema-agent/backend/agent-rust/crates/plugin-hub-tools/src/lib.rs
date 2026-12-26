//! Plugin builtin `platform_tools`: 8 công cụ GHTK, MISA và Đơn thuốc Quốc gia, gọi API nội bộ của CRM
//! (`/api/v1/hub-internal/**`), không gọi thẳng nền tảng ngoài.
//!
//! - `ghtk_public`: báo phí và tra vận đơn, `ToolAudience::Anyone`, chỉ đọc.
//! - `platform_internal`: tạo/hủy đơn GHTK, MISA, đơn thuốc, `ToolAudience::Internal`, từ chối trong nhóm chat.

pub mod ghtk_public;
pub mod hub_client;
pub mod platform_internal;

use std::sync::Arc;

use agent_proto::{AgentPlugin, PluginBundle, PluginContext, ToolHandler};
use async_trait::async_trait;

use crate::hub_client::HubClient;

#[derive(Debug, Default, Clone, Copy)]
pub struct PlatformToolsPlugin;

impl PlatformToolsPlugin {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl AgentPlugin for PlatformToolsPlugin {
    fn name(&self) -> &str {
        "platform_tools"
    }

    async fn register(&self, ctx: PluginContext) -> anyhow::Result<PluginBundle> {
        let hub = Arc::new(HubClient::from_context(&ctx));
        let mut tools: Vec<Arc<dyn ToolHandler>> = Vec::with_capacity(8);
        tools.extend(ghtk_public::tools(&hub));
        tools.extend(platform_internal::tools(&hub));
        Ok(PluginBundle {
            tools,
            ..PluginBundle::default()
        })
    }
}
