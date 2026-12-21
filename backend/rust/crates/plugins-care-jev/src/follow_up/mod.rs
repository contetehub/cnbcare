//! The `follow_up` plugin: writes once more, at the right time, to a customer whose one-to-one chat
//! went quiet, or leaves them alone. It declares the case `follow_up` that the agent's case engine
//! runs ([`case`]); the rules are pure code ([`rules`]). It reads the chat through `ctx.history`,
//! judges with Jev (the `judge` service) when it is on and sure, else with the chat model, and sends
//! only through the engine, so its messages count in the daily cap every case shares. No table, tool
//! or route of its own.

pub mod case;
pub mod rules;

use std::sync::Arc;

use agent_proto::{AgentPlugin, PluginBundle, PluginContext, RoleSpec};
use async_trait::async_trait;

pub use case::{
    case_key, follow_up_case, FollowUpCase, FollowUpObserver, FollowUpSettings, FollowUps, EVENT,
    HISTORY, KIND, STOP_WORDS,
};

/// Plugin name as the host knows it.
pub const PLUGIN_NAME: &str = "follow_up";

/// `AgentPlugin` registering the `follow_up` case and the observer that opens and wakes it.
#[derive(Debug, Default, Clone, Copy)]
pub struct FollowUpPlugin;

impl FollowUpPlugin {
    /// Creates the plugin.
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl AgentPlugin for FollowUpPlugin {
    fn name(&self) -> &str {
        PLUGIN_NAME
    }

    async fn register(&self, ctx: PluginContext) -> anyhow::Result<PluginBundle> {
        let settings = FollowUpSettings::of(&ctx.config)?;
        let follow_ups = Arc::new(FollowUps::new(
            ctx.cases.clone(),
            ctx.history.clone(),
            ctx.models.clone(),
            ctx.services.clone(),
            settings,
        ));
        let mut bundle = PluginBundle::default();
        bundle.cases = vec![Arc::new(follow_up_case(follow_ups.clone()))];
        bundle.observers = vec![Arc::new(FollowUpObserver::new(follow_ups))];
        bundle.role = Some(RoleSpec {
            title: "Chăm sóc".into(),
            channels: vec![],
            tools: ["get_datetime", "kb_search", "kb_read", "case_done", "case_wait_until"]
                .map(String::from)
                .to_vec(),
            default: true,
            proactive: true,
            turn_graph: false,
            prompt: String::new(),
        });
        Ok(bundle)
    }
}
