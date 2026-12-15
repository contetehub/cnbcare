//! The `jev` plugin: Jev (TypeSafe), a small model that answers typed yes/no, choice and score
//! questions with probabilities, given to the other plugins as the `judge` service
//! ([`agent_proto::JudgeService`]). It holds the key (sealed), the model and the day's token
//! allowance, and keeps what each day used; it registers no tool and no hook.

pub mod client;
pub mod plugin;
pub mod routes;
pub mod service;

use std::sync::Arc;

use agent_proto::{AgentPlugin, PluginBundle, PluginContext};
use async_trait::async_trait;

pub use client::{JevClient, Meter, ENDPOINT};
pub use plugin::{
    JevRuntime, JudgeSettings, SaveError, UsageDay, DEFAULT_DAILY_TOKENS, DEFAULT_MODEL, KEEP_DAYS,
    MAX_DAILY_TOKENS, USD_PER_INPUT_TOKEN,
};
pub use routes::jev_routes;
pub use service::SharedJudge;

/// Name the plugin registers under.
pub const PLUGIN_NAME: &str = "jev";

/// The jev plugin; `endpoint` overrides TypeSafe's (a fake one).
#[derive(Debug, Clone, Default)]
pub struct JevPlugin {
    endpoint: Option<String>,
}

impl JevPlugin {
    /// The plugin talking to TypeSafe.
    pub fn new() -> Self {
        Self::default()
    }

    /// The plugin talking to another endpoint.
    pub fn with_endpoint(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: Some(endpoint.into()),
        }
    }
}

#[async_trait]
impl AgentPlugin for JevPlugin {
    fn name(&self) -> &str {
        PLUGIN_NAME
    }

    async fn register(&self, ctx: PluginContext) -> anyhow::Result<PluginBundle> {
        let endpoint = self.endpoint.clone().or_else(|| {
            ctx.config
                .get("endpoint")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        });
        let client = endpoint.map_or_else(JevClient::new, JevClient::with_endpoint);
        let services = ctx.services.clone();
        let runtime = Arc::new(JevRuntime::new(ctx, client));
        services.provide_judge(Arc::new(SharedJudge::new(runtime.clone())));
        Ok(PluginBundle {
            admin_routes: Some(jev_routes(runtime)),
            ..PluginBundle::default()
        })
    }
}
