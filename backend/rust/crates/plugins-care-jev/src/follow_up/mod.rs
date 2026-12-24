//! The `follow_up` plugin: writes once more, at the right time, to a customer whose one-to-one chat
//! went quiet, or leaves them alone. It declares the case `follow_up` that the agent's case engine
//! runs ([`case`]); the rules are pure code ([`rules`]). It reads the chat through `ctx.history`,
//! judges with Jev (the `judge` service) when it is on and sure, else with the chat model, and sends
//! only through the engine, so its messages count in the daily cap every case shares. Which channels
//! are followed up is the `channel_policy` service's to say. No table, tool or route of its own.

pub mod case;
pub mod rules;

use std::sync::Arc;
use std::time::Duration;

use agent_proto::{
    AgentPlugin, PluginBackgroundJob, PluginBundle, PluginContext, PluginJobRunner, RoleSpec,
    ServiceHub,
};
use async_trait::async_trait;

pub use case::{
    case_key, follow_up_case, FollowUpCase, FollowUpObserver, FollowUpSettings, FollowUps,
    CHANNEL_OFF, EVENT, HISTORY, KIND, STOP_WORDS,
};

/// Plugin name as the host knows it.
pub const PLUGIN_NAME: &str = "follow_up";

/// Background job `"seed_channels"`: hands the channels of the old setting "channels" to the channel
/// policy once, so the chats followed up before the per-channel switch still are.
struct SeedChannelsJob {
    services: Arc<ServiceHub>,
    channels: Vec<String>,
}

#[async_trait]
impl PluginJobRunner for SeedChannelsJob {
    async fn run(&self) {
        loop {
            if let Some(policy) = self.services.channel_policy() {
                match policy.seed_proactive(&self.channels).await {
                    Ok(true) => break,
                    Ok(false) => {}
                    Err(err) => {
                        tracing::warn!(error = %err, "the followed-up channels were not carried over");
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        // Park until cancelled: the job manager restarts a job that ends.
        std::future::pending::<()>().await;
    }
}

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
        if ctx.services.token_meter().is_none() {
            tracing::warn!(plugin = PLUGIN_NAME, "no token meter: model calls run outside the daily token budget");
        }
        let settings = FollowUpSettings::of(&ctx.config)?;
        let seed_channels = SeedChannelsJob {
            services: ctx.services.clone(),
            channels: settings.channels.clone(),
        };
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
        bundle.background_jobs = vec![PluginBackgroundJob {
            plugin: PLUGIN_NAME.to_string(),
            name: "seed_channels".to_string(),
            runner: Arc::new(seed_channels),
        }];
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
            delegates: Vec::new(),
        });
        Ok(bundle)
    }
}
