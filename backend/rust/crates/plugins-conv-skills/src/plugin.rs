//! The conversations plugin at run time: observes messages (`MessageObserver`), classifies roles,
//! persists settings with a 5s TTL cache, relabels messages when staff lists change, and runs
//! retention / cut / embed background jobs.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agent_proto::{
    AgentPlugin, MessageObserver, ObservedMessage, Origin, PluginBackgroundJob, PluginBundle,
    PluginContext, PluginJobRunner, PluginStorage,
};
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use sqlx::{PgPool, Row};
use tracing::info;

use crate::episode_store::{EpisodeStore, PostgresEpisodeStore};
use crate::models::{conversation_id, ConvRole, NewMessage};
use crate::routes::conversations_routes;
use crate::scenarios::{CutJob, EmbedJob, Scenarios};
use crate::settings::{ChannelSetting, Settings};
use crate::store::{ConversationStore, PostgresConversationStore};

pub const PLUGIN_NAME: &str = "conversations";
pub const SETTINGS_KEY: &str = "settings";
pub const SETTINGS_TTL_S: f64 = 5.0;
pub const MAX_TEXT_CHARS: usize = 8000;
pub const CLEAN_EVERY_S: f64 = 3600.0;
pub const LATEST_MIGRATION: i32 = 1;
pub const NOT_MIGRATED: &str =
    "the plugin's tables are not there yet: run agent db migrate-plugins";

pub fn role_of(message: &ObservedMessage, channel: &ChannelSetting) -> ConvRole {
    if message.origin == Origin::Agent {
        return ConvRole::Agent;
    }
    if message.origin == Origin::Own || channel.staff.iter().any(|id| id == &message.sender_id) {
        return ConvRole::Staff;
    }
    ConvRole::Customer
}

/// Manages `Settings` in `PluginStorage` under `SETTINGS_KEY` with a 5-second in-memory TTL cache.
pub struct SettingsManager {
    storage: Arc<dyn PluginStorage>,
    cache: Mutex<Option<(Settings, Instant)>>,
}

impl SettingsManager {
    pub fn new(storage: Arc<dyn PluginStorage>) -> Self {
        Self {
            storage,
            cache: Mutex::new(None),
        }
    }

    pub async fn load(&self) -> anyhow::Result<Settings> {
        let ttl = Duration::from_secs_f64(SETTINGS_TTL_S);
        if let Ok(guard) = self.cache.lock() {
            if let Some((ref cached, read_at)) = *guard {
                if read_at.elapsed() < ttl {
                    return Ok(cached.clone());
                }
            }
        }

        let stored = self.storage.get(SETTINGS_KEY).await?;
        let settings = match stored {
            Some(val) if val.is_object() => {
                let parsed: Settings = serde_json::from_value(val).unwrap_or_default();
                parsed.validate_and_normalize().unwrap_or_default()
            }
            _ => Settings::default(),
        };

        if let Ok(mut guard) = self.cache.lock() {
            *guard = Some((settings.clone(), Instant::now()));
        }
        Ok(settings)
    }

    pub async fn save(&self, settings: Settings) -> anyhow::Result<Settings> {
        let normalized = settings
            .validate_and_normalize()
            .map_err(|msg| anyhow::anyhow!(msg))?;
        let raw = serde_json::to_value(&normalized)?;
        self.storage.put(SETTINGS_KEY, &raw).await?;
        if let Ok(mut guard) = self.cache.lock() {
            *guard = Some((normalized.clone(), Instant::now()));
        }
        Ok(normalized)
    }
}

pub struct ConversationsRuntime {
    pool: PgPool,
    pub store: Arc<dyn ConversationStore>,
    pub episodes: Arc<dyn EpisodeStore>,
    pub settings_mgr: Arc<SettingsManager>,
    pub scenarios: Arc<Scenarios>,
}

impl ConversationsRuntime {
    pub fn from_context(ctx: &PluginContext) -> Arc<Self> {
        let store: Arc<dyn ConversationStore> = Arc::new(PostgresConversationStore::new(
            ctx.db.clone(),
            ctx.tenant_id.clone(),
            ctx.agent_name.clone(),
        ));
        let episodes: Arc<dyn EpisodeStore> = Arc::new(PostgresEpisodeStore::new(
            ctx.db.clone(),
            ctx.tenant_id.clone(),
            ctx.agent_name.clone(),
        ));
        let settings_mgr = Arc::new(SettingsManager::new(Arc::clone(&ctx.storage)));
        let scenarios = Arc::new(Scenarios::new(
            Arc::clone(&store),
            Arc::clone(&episodes),
            Arc::clone(&settings_mgr),
            Arc::clone(&ctx.services),
            Arc::clone(&ctx.channels),
        ));
        Arc::new(Self {
            pool: ctx.db.clone(),
            store,
            episodes,
            settings_mgr,
            scenarios,
        })
    }

    /// Verifies that the plugin's migration has been applied and its `cv_*` tables exist.
    /// Returns `Err(NOT_MIGRATED)` (mapped to HTTP 503) when not yet migrated.
    pub async fn ready(&self) -> Result<(), String> {
        let row = sqlx::query(
            "SELECT \
                COALESCE((SELECT max(version) FROM agent_rt.agent_plugin_migration WHERE plugin = $1), 0) AS applied, \
                (to_regclass('agent_rt.cv_conversation') IS NOT NULL \
                 AND to_regclass('agent_rt.cv_message') IS NOT NULL \
                 AND to_regclass('agent_rt.cv_episode') IS NOT NULL \
                 AND to_regclass('agent_rt.cv_episode_vector') IS NOT NULL) AS tables_ok",
        )
        .bind(PLUGIN_NAME)
        .fetch_one(&self.pool)
        .await
        .map_err(|_| NOT_MIGRATED.to_string())?;

        let applied: i32 = row.try_get("applied").unwrap_or(0);
        let tables_ok: bool = row.try_get("tables_ok").unwrap_or(false);
        if applied < LATEST_MIGRATION || !tables_ok {
            return Err(NOT_MIGRATED.to_string());
        }
        Ok(())
    }

    // --- settings ---

    pub async fn settings(&self) -> anyhow::Result<Settings> {
        self.settings_mgr.load().await
    }

    /// Stores settings and relabels earlier inbound messages for people added to or removed from
    /// each channel's staff list.
    pub async fn save_settings(&self, settings: Settings) -> anyhow::Result<Settings> {
        let before = self.settings().await?;
        let saved = self.settings_mgr.save(settings).await?;

        let mut all_channels: HashSet<&str> = HashSet::new();
        for ch in before.channels.keys() {
            all_channels.insert(ch.as_str());
        }
        for ch in saved.channels.keys() {
            all_channels.insert(ch.as_str());
        }

        let default_ch = ChannelSetting::default();
        for channel in all_channels {
            let was: HashSet<&str> = before
                .channels
                .get(channel)
                .unwrap_or(&default_ch)
                .staff
                .iter()
                .map(String::as_str)
                .collect();
            let now: HashSet<&str> = saved
                .channels
                .get(channel)
                .unwrap_or(&default_ch)
                .staff
                .iter()
                .map(String::as_str)
                .collect();

            let added: Vec<String> = now
                .difference(&was)
                .map(|s| (*s).to_string())
                .collect();
            let removed: Vec<String> = was
                .difference(&now)
                .map(|s| (*s).to_string())
                .collect();

            if !added.is_empty() {
                let _ = self.store.relabel(channel, &added, ConvRole::Staff).await?;
            }
            if !removed.is_empty() {
                let _ = self
                    .store
                    .relabel(channel, &removed, ConvRole::Customer)
                    .await?;
            }
        }

        Ok(saved)
    }

    // --- hearing ---

    pub async fn hear(&self, message: &ObservedMessage) -> anyhow::Result<()> {
        let settings = self.settings().await?;
        let Some(channel) = settings.channels.get(&message.channel) else {
            return Ok(());
        };
        if !channel.enabled {
            return Ok(());
        }

        let text: String = message.text.trim().chars().take(MAX_TEXT_CHARS).collect();
        if text.is_empty() || message.conversation_id.is_empty() || message.message_id.is_empty() {
            return Ok(());
        }

        let role = role_of(message, channel);
        let title_hint = if role == ConvRole::Customer && !message.is_group {
            message.sender_name.clone()
        } else {
            String::new()
        };

        let new_msg = NewMessage {
            conversation_id: conversation_id(&message.channel, &message.conversation_id),
            channel: message.channel.clone(),
            external_id: message.conversation_id.clone(),
            is_group: message.is_group,
            title_hint,
            message_id: message.message_id.clone(),
            sender_id: message.sender_id.clone(),
            sender_name: message.sender_name.clone(),
            role,
            origin: message.origin,
            at: message.at,
            text,
            answered: message.answered,
            meta: serde_json::json!({}),
        };

        let _ = self.store.add(&new_msg).await?;
        Ok(())
    }

    // --- retention ---

    /// Deletes messages older than `retention_days`; returns how many messages were deleted.
    pub async fn clean(&self) -> anyhow::Result<i64> {
        let days = self.settings().await?.retention_days;
        if days <= 0 {
            return Ok(0);
        }
        let cutoff = Utc::now() - ChronoDuration::days(i64::from(days));
        self.store.purge_before(cutoff).await
    }

    pub async fn keep_clean(&self) {
        let interval = Duration::from_secs_f64(CLEAN_EVERY_S);
        loop {
            tokio::time::sleep(interval).await;
            if let Ok(gone) = self.clean().await {
                if gone > 0 {
                    info!("conversations: {gone} old messages deleted");
                }
            }
        }
    }
}

struct ConversationsObserver(Arc<ConversationsRuntime>);

#[async_trait]
impl MessageObserver for ConversationsObserver {
    async fn observe(&self, message: &ObservedMessage) -> anyhow::Result<()> {
        self.0.hear(message).await
    }
}

struct RetentionJob(Arc<ConversationsRuntime>);

#[async_trait]
impl PluginJobRunner for RetentionJob {
    async fn run(&self) {
        self.0.keep_clean().await;
    }
}

/// The `conversations` `AgentPlugin` implementation.
#[derive(Debug, Clone, Default)]
pub struct ConversationsPlugin;

impl ConversationsPlugin {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl AgentPlugin for ConversationsPlugin {
    fn name(&self) -> &str {
        PLUGIN_NAME
    }

    async fn register(&self, ctx: PluginContext) -> anyhow::Result<PluginBundle> {
        let runtime = ConversationsRuntime::from_context(&ctx);
        let router = conversations_routes(Arc::clone(&runtime));

        let mut bundle = PluginBundle::default();
        bundle.admin_routes = Some(router);
        bundle.observers.push(Arc::new(ConversationsObserver(Arc::clone(&runtime))));
        bundle.tools.push(runtime.scenarios.tool());
        bundle.pre_model_hooks.push(runtime.scenarios.hook());
        bundle.background_jobs.push(PluginBackgroundJob {
            plugin: PLUGIN_NAME.to_string(),
            name: "retention".to_string(),
            runner: Arc::new(RetentionJob(Arc::clone(&runtime))),
        });
        bundle.background_jobs.push(PluginBackgroundJob {
            plugin: PLUGIN_NAME.to_string(),
            name: "cut".to_string(),
            runner: Arc::new(CutJob(Arc::clone(&runtime.scenarios))),
        });
        bundle.background_jobs.push(PluginBackgroundJob {
            plugin: PLUGIN_NAME.to_string(),
            name: "embed".to_string(),
            runner: Arc::new(EmbedJob(Arc::clone(&runtime.scenarios))),
        });

        Ok(bundle)
    }
}
