//! Nhân sự Lễ tân: mặc định của làn trả lời khách. Danh sách công cụ là danh sách chủ duyệt (L7, 21/12/2026),
//! thêm 2 công cụ chỉ đọc của `platform_tools` để báo phí và tra vận đơn GHTK (chủ yêu cầu 25/12/2026).

use agent_proto::{AgentPlugin, PluginBundle, PluginContext, RoleSpec};
use async_trait::async_trait;

const TOOLS: [&str; 12] = [
    "get_datetime",
    "memory",
    "web_search",
    "web_fetch",
    "kb_search",
    "kb_read",
    "scenario_search",
    "skill_list",
    "skill_view",
    "skill_search",
    "ghtk_estimate_fee",
    "ghtk_track_order",
];

#[derive(Debug, Default, Clone, Copy)]
pub struct LeTanPlugin;

impl LeTanPlugin {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl AgentPlugin for LeTanPlugin {
    fn name(&self) -> &str {
        "le_tan"
    }

    async fn register(&self, _ctx: PluginContext) -> anyhow::Result<PluginBundle> {
        Ok(PluginBundle {
            role: Some(RoleSpec {
                title: "Lễ tân".to_owned(),
                channels: Vec::new(),
                tools: TOOLS.iter().map(|t| (*t).to_owned()).collect(),
                default: true,
                proactive: false,
                turn_graph: true,
                prompt: String::new(),
                delegates: Vec::new(),
            }),
            ..PluginBundle::default()
        })
    }
}
