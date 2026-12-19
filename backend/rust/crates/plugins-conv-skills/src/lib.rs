//! Pure-Rust `conversations` plugin crate: captures multi-channel conversations, redacts PII,
//! cuts customer-staff episodes, indexes pgvector + tsvector scenarios, serves admin routes,
//! and provides `scenario_search` tool + `scenario_examples` pre-model hook.

pub mod episode_store;
pub mod episodes;
pub mod models;
pub mod plugin;
pub mod redact;
pub mod routes;
pub mod scenario_models;
pub mod scenarios;
pub mod settings;
pub mod store;
pub mod words;

pub use episode_store::{EpisodeStore, PostgresEpisodeStore};
pub use episodes::{cut, fingerprint_of, Draft};
pub use models::{conversation_id, ConvMessage, ConvRole, Conversation, NewMessage, Person};
pub use plugin::{
    role_of, ConversationsPlugin, ConversationsRuntime, SettingsManager, CLEAN_EVERY_S,
    LATEST_MIGRATION, MAX_TEXT_CHARS, NOT_MIGRATED, PLUGIN_NAME, SETTINGS_KEY, SETTINGS_TTL_S,
};
pub use redact::mask;
pub use routes::conversations_routes;
pub use scenario_models::{episode_id, Counts, Episode, Hit, HitHow, Reach, Scope};
pub use scenarios::{
    render, CutJob, CutResult, EmbedError, EmbedJob, ScenarioExamplesHook, ScenarioSearchTool,
    Scenarios,
};
pub use settings::{ChannelSetting, ScenarioSettings, Settings};
pub use store::{ConversationStore, PostgresConversationStore};
pub use words::{fold, meaningful, query_terms, terms, words};
