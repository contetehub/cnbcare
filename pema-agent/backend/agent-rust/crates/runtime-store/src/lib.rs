//! PostgreSQL runtime stores, local service home, agent profile loader, role/schema bootstrap,
//! plugin SQL migrator, runtime settings, model settings/catalog/router, plugin KV records,
//! durable ingress queue, and case persistence for schema `agent_rt`.

pub mod agent_settings;
pub mod case_store;
pub mod db;
pub mod db_roles;
pub mod home;
pub mod ingress_store;
pub mod model_catalog;
pub mod model_entries;
pub mod model_settings;
pub mod plugin_records;
pub mod profile;
pub mod storage;

pub use agent_settings::{
    resolve_agent, AgentSettingsStore, CasesConfig, EffectiveAgent, PostgresAgentSettingsStore,
    SettingsError, StoredAgentSettings, TokenBudget, ToolToggleInfo,
};
pub use case_store::{CaseEventRow, PostgresCaseStore};
pub use db::{is_connection_error, retrying, sanitize_json_nul, AgentDatabase};
pub use db_roles::{
    apply_baseline_schema, bootstrap_role, ensure_database, libpq_url,
    load_migration_files_from_dir, split_sql_statements, validate_plugin_prefix,
    PostgresPluginDbMigrator, BASELINE_STATEMENTS, DATA_TABLES, READ_TABLES, RESERVED_PREFIXES,
    RUNTIME_ROLE, SCHEMA, TRACE_TABLES, UPGRADE_STATEMENTS,
};
pub use home::{
    is_valid_hex_key, HomeError, ServiceHome, DATA_DIR_ENV, DEFAULT_HOME_DIR_NAME, INSTALLED_DIR,
    PLUGIN_DIR_ENV, SECRET_KEY_ENV, SECRET_KEY_FILE,
};
pub use ingress_store::{
    PostgresIngressStore, PostgresSessionLocks, SessionBusyError, SessionLockGuard,
};
pub use model_catalog::list_models;
pub use model_entries::{
    dialect_as_str, parse_dialect, parse_provider, parse_reasoning, provider_as_str,
    reasoning_as_str, ModelEntry, PostgresModelEntryStore, MAX_ENTRIES,
};
pub use model_settings::{
    decrypt_api_key, resolve_effective_model, DynamicModelRouter, ModelAdmin, ModelAdminError,
    ModelClientFactory, PostgresModelSettingsStore, ResolvedModel, StoredModelSettings,
};
pub use plugin_records::{
    PluginState, PostgresPluginRecords, PostgresPluginStateStore, MAX_KEY_CHARS, MAX_LIST,
    MAX_VALUE_BYTES,
};
pub use profile::{
    fill_variables, load_profile, AgentSection, ChannelWait, ContextSection, GuardsSection,
    LoopSection, MemorySection, ModelSection, PluginsSection, Profile, PromptSection, QueueMode,
};
pub use storage::{
    clamp_page, like_pattern, ActivityStore, AdminMessageRow, AdminPage, AdminSessionDetail,
    AdminSessionSummary, AdminTraceEventRow, AdminTurnDetail, AdminTurnSummary, AdminUsageDay,
    AdminUsageReport, PostgresMemoryBackend, PostgresSessionStore, PostgresTracer, SessionInfo,
    SessionOwnerError,
};
