//! Database role bootstrap, `agent_rt.*` baseline DDL (`0001_baseline.sql`..`0009_turn_graph.sql`),
//! and `PostgresPluginDbMigrator` implementing `agent_proto::PluginDbMigrator`.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use agent_proto::PluginDbMigrator;
use anyhow::{bail, Context};
use async_trait::async_trait;
use regex::Regex;
use sha2::{Digest, Sha256};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Row};
use url::Url;

pub const RUNTIME_ROLE: &str = "agent_rt_app";
pub const PASSWORD_ENV: &str = "AGENT_RT_APP_PASSWORD";
pub const MIGRATION_URL_ENV: &str = "AGENT_MIGRATION_DATABASE_URL";
pub const SCHEMA: &str = "agent_rt";
pub const MIN_PASSWORD_CHARS: usize = 16;
pub const PLUGIN_TABLE_RIGHTS: &str = "SELECT, INSERT, UPDATE, DELETE";
pub const MAINTENANCE_DATABASES: &[&str] = &["postgres", "template1"];
pub const RESERVED_PREFIXES: &[&str] = &["agent_", "pg_"];

pub const DATA_TABLES: &[&str] = &[
    "agent_memory",
    "agent_session",
    "agent_message",
    "agent_conversation",
    "agent_ingress",
    "agent_model_settings",
    "agent_model_entry",
    "agent_settings",
    "agent_case",
    "agent_case_event",
    "agent_plugin",
    "agent_plugin_record",
];
pub const TRACE_TABLES: &[&str] = &["agent_turn", "agent_turn_event"];
pub const READ_TABLES: &[&str] = &["agent_plugin_migration"];

fn file_pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(\d{4})_[a-z0-9_]+\.sql$").expect("valid regex"))
}

fn prefix_pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z][a-z0-9]*_$").expect("valid regex"))
}

fn created_table_pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?i)\bCREATE\s+(?:UNLOGGED\s+)?TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?(?:"?agent_rt"?\.)?"?([A-Za-z_][A-Za-z0-9_]*)"#,
        )
        .expect("valid regex")
    })
}

/// Complete idempotent DDL for schema `agent_rt` reflecting migrations `0001_baseline.sql` through
/// `0009_turn_graph.sql`.
pub const BASELINE_STATEMENTS: &[&str] = &[
    "CREATE SCHEMA IF NOT EXISTS agent_rt",
    r#"CREATE TABLE IF NOT EXISTS agent_rt.agent_conversation (
        tenant_id text NOT NULL,
        agent text NOT NULL,
        channel text NOT NULL,
        conversation_id text NOT NULL,
        epoch integer DEFAULT 0 NOT NULL,
        updated_at timestamp with time zone DEFAULT now() NOT NULL,
        CONSTRAINT agent_conversation_pkey PRIMARY KEY (tenant_id, agent, channel, conversation_id),
        CONSTRAINT agent_conversation_epoch CHECK ((epoch >= 0)),
        CONSTRAINT agent_conversation_id_size CHECK (((char_length(conversation_id) >= 1) AND (char_length(conversation_id) <= 500)))
    )"#,
    r#"CREATE TABLE IF NOT EXISTS agent_rt.agent_ingress (
        id bigint GENERATED ALWAYS AS IDENTITY NOT NULL,
        tenant_id text NOT NULL,
        agent text NOT NULL,
        channel text NOT NULL,
        external_id text NOT NULL,
        conversation_id text NOT NULL,
        user_id text NOT NULL,
        session_id text NOT NULL,
        text text NOT NULL,
        metadata jsonb DEFAULT '{}'::jsonb NOT NULL,
        status text DEFAULT 'queued'::text NOT NULL,
        attempts integer DEFAULT 0 NOT NULL,
        error_kind text,
        reply jsonb,
        received_at timestamp with time zone DEFAULT now() NOT NULL,
        started_at timestamp with time zone,
        finished_at timestamp with time zone,
        delivery text,
        delivery_attempts integer DEFAULT 0 NOT NULL,
        delivered_parts integer DEFAULT 0 NOT NULL,
        delivery_error text,
        delivery_at timestamp with time zone,
        delivery_after timestamp with time zone,
        CONSTRAINT agent_ingress_pkey PRIMARY KEY (id),
        CONSTRAINT agent_ingress_once UNIQUE (tenant_id, agent, channel, external_id),
        CONSTRAINT agent_ingress_attempts CHECK ((attempts >= 0)),
        CONSTRAINT agent_ingress_delivery CHECK (((delivery IS NULL) OR (delivery = ANY (ARRAY['pending'::text, 'sending'::text, 'sent'::text, 'failed'::text, 'skipped'::text])))),
        CONSTRAINT agent_ingress_delivery_error_size CHECK (((delivery_error IS NULL) OR (char_length(delivery_error) <= 1000))),
        CONSTRAINT agent_ingress_external_id_size CHECK (((char_length(external_id) >= 1) AND (char_length(external_id) <= 200))),
        CONSTRAINT agent_ingress_reply_when_done CHECK (((status = 'done'::text) = (reply IS NOT NULL))),
        CONSTRAINT agent_ingress_status CHECK ((status = ANY (ARRAY['queued'::text, 'processing'::text, 'done'::text, 'failed'::text, 'dead'::text]))),
        CONSTRAINT agent_ingress_text_size CHECK (((char_length(text) >= 1) AND (char_length(text) <= 20000)))
    )"#,
    r#"CREATE TABLE IF NOT EXISTS agent_rt.agent_memory (
        tenant_id text NOT NULL,
        agent text NOT NULL,
        target text NOT NULL,
        user_id text DEFAULT ''::text NOT NULL,
        content text DEFAULT ''::text NOT NULL,
        version integer NOT NULL,
        updated_at timestamp with time zone DEFAULT now() NOT NULL,
        CONSTRAINT agent_memory_pkey PRIMARY KEY (tenant_id, agent, target, user_id),
        CONSTRAINT agent_memory_content_size CHECK ((char_length(content) <= 20000)),
        CONSTRAINT agent_memory_target CHECK ((target = ANY (ARRAY['agent'::text, 'user'::text]))),
        CONSTRAINT agent_memory_user_only_for_user CHECK (((target = 'agent'::text) = (user_id = ''::text))),
        CONSTRAINT agent_memory_version CHECK ((version >= 1))
    )"#,
    r#"CREATE TABLE IF NOT EXISTS agent_rt.agent_session (
        tenant_id text NOT NULL,
        session_id text NOT NULL,
        agent text NOT NULL,
        channel text,
        user_id text,
        message_count integer DEFAULT 0 NOT NULL,
        prompt_text text,
        prompt_fingerprint text,
        summary text,
        first_kept integer,
        created_at timestamp with time zone DEFAULT now() NOT NULL,
        updated_at timestamp with time zone DEFAULT now() NOT NULL,
        CONSTRAINT agent_session_pkey PRIMARY KEY (tenant_id, session_id),
        CONSTRAINT agent_session_compaction_pair CHECK (((summary IS NULL) = (first_kept IS NULL))),
        CONSTRAINT agent_session_id_size CHECK (((char_length(session_id) >= 1) AND (char_length(session_id) <= 200))),
        CONSTRAINT agent_session_message_count CHECK ((message_count >= 0)),
        CONSTRAINT agent_session_prompt_pair CHECK (((prompt_text IS NULL) = (prompt_fingerprint IS NULL)))
    )"#,
    r#"CREATE TABLE IF NOT EXISTS agent_rt.agent_message (
        tenant_id text NOT NULL,
        session_id text NOT NULL,
        seq integer NOT NULL,
        uid uuid NOT NULL,
        message jsonb NOT NULL,
        created_at timestamp with time zone DEFAULT now() NOT NULL,
        CONSTRAINT agent_message_pkey PRIMARY KEY (tenant_id, session_id, seq),
        CONSTRAINT agent_message_uid UNIQUE (uid),
        CONSTRAINT agent_message_seq CHECK ((seq >= 1)),
        CONSTRAINT agent_message_tenant_id_session_id_fkey FOREIGN KEY (tenant_id, session_id)
            REFERENCES agent_rt.agent_session(tenant_id, session_id) ON DELETE CASCADE
    )"#,
    r#"CREATE TABLE IF NOT EXISTS agent_rt.agent_model_entry (
        tenant_id text NOT NULL,
        agent text NOT NULL,
        id text NOT NULL,
        label text NOT NULL,
        provider text NOT NULL,
        model text NOT NULL,
        base_url text,
        reasoning text,
        dialect text,
        api_key_enc text,
        window_tokens integer,
        created_at timestamp with time zone DEFAULT now() NOT NULL,
        updated_at timestamp with time zone DEFAULT now() NOT NULL,
        CONSTRAINT agent_model_entry_pkey PRIMARY KEY (tenant_id, agent, id),
        CONSTRAINT agent_model_entry_base_url CHECK (((base_url IS NULL) OR ((base_url ~ '^https?://'::text) AND (char_length(base_url) <= 500)))),
        CONSTRAINT agent_model_entry_dialect CHECK (((dialect IS NULL) OR (dialect = ANY (ARRAY['deepseek'::text, 'openai'::text])))),
        CONSTRAINT agent_model_entry_id CHECK ((id ~ '^[0-9a-f]{32}$'::text)),
        CONSTRAINT agent_model_entry_label CHECK (((char_length(label) >= 1) AND (char_length(label) <= 100))),
        CONSTRAINT agent_model_entry_model CHECK (((char_length(model) >= 1) AND (char_length(model) <= 200))),
        CONSTRAINT agent_model_entry_provider CHECK ((provider = ANY (ARRAY['openai-compatible'::text, 'anthropic'::text]))),
        CONSTRAINT agent_model_entry_reasoning CHECK (((reasoning IS NULL) OR (reasoning = ANY (ARRAY['off'::text, 'low'::text, 'medium'::text, 'high'::text])))),
        CONSTRAINT agent_model_entry_window CHECK (((window_tokens IS NULL) OR (window_tokens BETWEEN 4000 AND 2000000)))
    )"#,
    r#"CREATE TABLE IF NOT EXISTS agent_rt.agent_model_settings (
        tenant_id text NOT NULL,
        agent text NOT NULL,
        provider text,
        model text,
        base_url text,
        reasoning text,
        dialect text,
        api_key_enc text,
        version integer DEFAULT 1 NOT NULL,
        updated_at timestamp with time zone DEFAULT now() NOT NULL,
        entry_id text,
        window_tokens integer,
        CONSTRAINT agent_model_settings_pkey PRIMARY KEY (tenant_id, agent),
        CONSTRAINT agent_model_base_url CHECK (((base_url IS NULL) OR ((base_url ~ '^https?://'::text) AND (char_length(base_url) <= 500)))),
        CONSTRAINT agent_model_dialect CHECK (((dialect IS NULL) OR (dialect = ANY (ARRAY['deepseek'::text, 'openai'::text])))),
        CONSTRAINT agent_model_name_size CHECK (((model IS NULL) OR ((char_length(model) >= 1) AND (char_length(model) <= 200)))),
        CONSTRAINT agent_model_provider CHECK (((provider IS NULL) OR (provider = ANY (ARRAY['openai-compatible'::text, 'anthropic'::text])))),
        CONSTRAINT agent_model_reasoning CHECK (((reasoning IS NULL) OR (reasoning = ANY (ARRAY['off'::text, 'low'::text, 'medium'::text, 'high'::text])))),
        CONSTRAINT agent_model_version CHECK ((version >= 1)),
        CONSTRAINT agent_model_window CHECK (((window_tokens IS NULL) OR (window_tokens BETWEEN 4000 AND 2000000)))
    )"#,
    r#"CREATE TABLE IF NOT EXISTS agent_rt.agent_plugin (
        tenant_id text NOT NULL,
        agent text NOT NULL,
        name text NOT NULL,
        enabled boolean DEFAULT false NOT NULL,
        config jsonb DEFAULT '{}'::jsonb NOT NULL,
        secrets_enc text,
        install jsonb,
        last_error text,
        updated_at timestamp with time zone DEFAULT now() NOT NULL,
        CONSTRAINT agent_plugin_pkey PRIMARY KEY (tenant_id, agent, name),
        CONSTRAINT agent_plugin_config_object CHECK ((jsonb_typeof(config) = 'object'::text)),
        CONSTRAINT agent_plugin_config_size CHECK ((pg_column_size(config) <= 65536)),
        CONSTRAINT agent_plugin_error_size CHECK (((last_error IS NULL) OR (char_length(last_error) <= 4000))),
        CONSTRAINT agent_plugin_name CHECK ((name ~ '^[a-z0-9][a-z0-9_-]{0,63}$'::text))
    )"#,
    r#"CREATE TABLE IF NOT EXISTS agent_rt.agent_plugin_migration (
        plugin text NOT NULL,
        version integer NOT NULL,
        name text NOT NULL,
        checksum text NOT NULL,
        table_prefix text NOT NULL,
        applied_at timestamp with time zone DEFAULT now() NOT NULL,
        CONSTRAINT agent_plugin_migration_pkey PRIMARY KEY (plugin, version),
        CONSTRAINT agent_plugin_migration_prefix CHECK ((table_prefix ~ '^[a-z][a-z0-9]*_$'::text)),
        CONSTRAINT agent_plugin_migration_version CHECK ((version > 0))
    )"#,
    r#"CREATE TABLE IF NOT EXISTS agent_rt.agent_plugin_record (
        tenant_id text NOT NULL,
        agent text NOT NULL,
        plugin text NOT NULL,
        key text NOT NULL,
        value jsonb NOT NULL,
        updated_at timestamp with time zone DEFAULT now() NOT NULL,
        CONSTRAINT agent_plugin_record_pkey PRIMARY KEY (tenant_id, agent, plugin, key),
        CONSTRAINT agent_plugin_record_key CHECK (((char_length(key) >= 1) AND (char_length(key) <= 300))),
        CONSTRAINT agent_plugin_record_plugin CHECK ((plugin ~ '^[a-z0-9][a-z0-9_-]{0,63}$'::text)),
        CONSTRAINT agent_plugin_record_size CHECK ((pg_column_size(value) <= 262144))
    )"#,
    r#"CREATE TABLE IF NOT EXISTS agent_rt.agent_turn (
        turn_id uuid NOT NULL,
        tenant_id text NOT NULL,
        session_id text NOT NULL,
        agent text NOT NULL,
        model text NOT NULL,
        channel text,
        user_id text,
        started_at timestamp with time zone NOT NULL,
        duration_ms integer NOT NULL,
        stop text NOT NULL,
        steps integer NOT NULL,
        error_kind text,
        compactions integer NOT NULL,
        input_tokens integer NOT NULL,
        output_tokens integer NOT NULL,
        cache_read_tokens integer NOT NULL,
        cache_write_tokens integer NOT NULL,
        reasoning_tokens integer NOT NULL,
        CONSTRAINT agent_turn_pkey PRIMARY KEY (turn_id),
        CONSTRAINT agent_turn_error_kind CHECK (((stop = 'error'::text) = (error_kind IS NOT NULL))),
        CONSTRAINT agent_turn_stop CHECK ((stop = ANY (ARRAY['completed'::text, 'max_steps'::text, 'deadline'::text, 'budget'::text, 'loop'::text, 'graph'::text, 'error'::text])))
    )"#,
    r#"CREATE TABLE IF NOT EXISTS agent_rt.agent_turn_event (
        turn_id uuid NOT NULL,
        seq integer NOT NULL,
        kind text NOT NULL,
        step integer NOT NULL,
        name text DEFAULT ''::text NOT NULL,
        duration_ms integer NOT NULL,
        is_error boolean NOT NULL,
        detail jsonb DEFAULT '{}'::jsonb NOT NULL,
        CONSTRAINT agent_turn_event_pkey PRIMARY KEY (turn_id, seq),
        CONSTRAINT agent_turn_event_kind CHECK ((kind = ANY (ARRAY['model_call'::text, 'tool_call'::text, 'compaction'::text, 'memory_flush'::text, 'repair'::text, 'model_retry'::text, 'guard'::text, 'inbox'::text, 'node'::text]))),
        CONSTRAINT agent_turn_event_turn_id_fkey FOREIGN KEY (turn_id)
            REFERENCES agent_rt.agent_turn(turn_id) ON DELETE CASCADE
    )"#,
    r#"CREATE TABLE IF NOT EXISTS agent_rt.agent_settings (
        tenant_id text NOT NULL,
        agent text NOT NULL,
        timezone text,
        failure_reply text,
        variables jsonb DEFAULT '{}'::jsonb NOT NULL,
        persona text,
        rules text,
        memory_enabled boolean,
        memory_agent_chars integer,
        memory_user_chars integer,
        tools jsonb DEFAULT '{}'::jsonb NOT NULL,
        version integer DEFAULT 1 NOT NULL,
        updated_at timestamp with time zone DEFAULT now() NOT NULL,
        updated_by text,
        cases_enabled boolean,
        proactive_per_person_per_day integer,
        tokens_per_session_per_day bigint,
        tokens_per_day bigint,
        max_steps integer,
        max_output_tokens integer,
        max_turn_s double precision,
        max_turn_tokens integer,
        stop_after_repeats integer,
        error_streak_stop integer,
        compact_at double precision,
        keep_recent_ratio double precision,
        max_parallel_tools integer,
        max_tool_calls_per_step integer,
        CONSTRAINT agent_settings_pkey PRIMARY KEY (tenant_id, agent),
        CONSTRAINT agent_settings_timezone CHECK (((timezone IS NULL) OR ((char_length(timezone) >= 1) AND (char_length(timezone) <= 64)))),
        CONSTRAINT agent_settings_failure_reply CHECK (((failure_reply IS NULL) OR (char_length(failure_reply) <= 1000))),
        CONSTRAINT agent_settings_persona CHECK (((persona IS NULL) OR (char_length(persona) <= 20000))),
        CONSTRAINT agent_settings_rules CHECK (((rules IS NULL) OR (char_length(rules) <= 20000))),
        CONSTRAINT agent_settings_memory_agent CHECK (((memory_agent_chars IS NULL) OR ((memory_agent_chars >= 100) AND (memory_agent_chars <= 20000)))),
        CONSTRAINT agent_settings_memory_user CHECK (((memory_user_chars IS NULL) OR ((memory_user_chars >= 100) AND (memory_user_chars <= 20000)))),
        CONSTRAINT agent_settings_variables CHECK ((jsonb_typeof(variables) = 'object'::text)),
        CONSTRAINT agent_settings_tools CHECK ((jsonb_typeof(tools) = 'object'::text)),
        CONSTRAINT agent_settings_version CHECK ((version >= 1)),
        CONSTRAINT agent_settings_proactive_cap CHECK (((proactive_per_person_per_day IS NULL) OR ((proactive_per_person_per_day >= 1) AND (proactive_per_person_per_day <= 20)))),
        CONSTRAINT agent_settings_tokens_per_session CHECK (((tokens_per_session_per_day IS NULL) OR ((tokens_per_session_per_day >= 10000) AND (tokens_per_session_per_day <= 100000000)))),
        CONSTRAINT agent_settings_tokens_per_day CHECK (((tokens_per_day IS NULL) OR ((tokens_per_day >= 100000) AND (tokens_per_day <= 2000000000)))),
        CONSTRAINT agent_settings_limits CHECK (
            (max_steps IS NULL OR max_steps BETWEEN 1 AND 50)
            AND (max_output_tokens IS NULL OR max_output_tokens BETWEEN 64 AND 32768)
            AND (max_turn_s IS NULL OR max_turn_s BETWEEN 10 AND 1800)
            AND (max_turn_tokens IS NULL OR max_turn_tokens BETWEEN 1000 AND 10000000)
            AND (stop_after_repeats IS NULL OR stop_after_repeats BETWEEN 2 AND 50)
            AND (error_streak_stop IS NULL OR error_streak_stop BETWEEN 2 AND 50)
            AND (compact_at IS NULL OR compact_at BETWEEN 0.3 AND 0.95)
            AND (keep_recent_ratio IS NULL OR keep_recent_ratio BETWEEN 0 AND 0.6)
            AND (max_parallel_tools IS NULL OR max_parallel_tools BETWEEN 1 AND 32)
            AND (max_tool_calls_per_step IS NULL OR max_tool_calls_per_step BETWEEN 1 AND 64)
        )
    )"#,
    r#"CREATE TABLE IF NOT EXISTS agent_rt.agent_case (
        id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
        tenant_id text NOT NULL,
        agent text NOT NULL,
        plugin text NOT NULL,
        kind text NOT NULL,
        key text NOT NULL,
        channel text NOT NULL,
        conversation_id text NOT NULL,
        user_id text NOT NULL,
        session_id text NOT NULL,
        goal text NOT NULL,
        status text NOT NULL,
        node text NOT NULL,
        state jsonb DEFAULT '{}'::jsonb NOT NULL,
        wait_for text,
        wake_at timestamp with time zone,
        deadline timestamp with time zone NOT NULL,
        turns integer DEFAULT 0 NOT NULL,
        proactive_sent integer DEFAULT 0 NOT NULL,
        end_reason text,
        version integer DEFAULT 0 NOT NULL,
        created_at timestamp with time zone DEFAULT now() NOT NULL,
        updated_at timestamp with time zone DEFAULT now() NOT NULL,
        closed_at timestamp with time zone,
        pending jsonb,
        CONSTRAINT agent_case_status CHECK ((status = ANY (ARRAY['open'::text, 'waiting'::text, 'needs_human'::text, 'done'::text, 'stopped'::text]))),
        CONSTRAINT agent_case_wait_for CHECK (((wait_for IS NULL) OR (wait_for = ANY (ARRAY['customer'::text, 'clock'::text, 'event'::text])))),
        CONSTRAINT agent_case_ended CHECK (((status = ANY (ARRAY['done'::text, 'stopped'::text])) = (end_reason IS NOT NULL))),
        CONSTRAINT agent_case_state CHECK ((jsonb_typeof(state) = 'object'::text)),
        CONSTRAINT agent_case_counts CHECK (((turns >= 0) AND (proactive_sent >= 0) AND (version >= 0))),
        CONSTRAINT agent_case_texts CHECK (((char_length(kind) <= 64) AND (char_length(key) <= 200) AND (char_length(goal) <= 500) AND (char_length(node) <= 64) AND ((end_reason IS NULL) OR (char_length(end_reason) <= 300)))),
        CONSTRAINT agent_case_pending CHECK (((pending IS NULL) OR ((jsonb_typeof(pending) = 'object'::text) AND (char_length((pending)::text) <= 2000))))
    )"#,
    r#"CREATE TABLE IF NOT EXISTS agent_rt.agent_case_event (
        case_id bigint NOT NULL REFERENCES agent_rt.agent_case(id) ON DELETE CASCADE,
        seq integer NOT NULL,
        at timestamp with time zone DEFAULT now() NOT NULL,
        kind text NOT NULL,
        node text,
        detail jsonb DEFAULT '{}'::jsonb NOT NULL,
        CONSTRAINT agent_case_event_pkey PRIMARY KEY (case_id, seq),
        CONSTRAINT agent_case_event_kind CHECK ((kind = ANY (ARRAY['opened'::text, 'woken'::text, 'blocked'::text, 'sent'::text, 'decision'::text, 'stopped'::text, 'error'::text, 'lost'::text]))),
        CONSTRAINT agent_case_event_detail CHECK (((jsonb_typeof(detail) = 'object'::text) AND (char_length((detail)::text) <= 2000)))
    )"#,
    // Indexes
    "CREATE INDEX IF NOT EXISTS agent_ingress_delivery_open ON agent_rt.agent_ingress USING btree (agent, session_id, id) WHERE (delivery = ANY (ARRAY['pending'::text, 'sending'::text]))",
    "CREATE INDEX IF NOT EXISTS agent_ingress_open_idx ON agent_rt.agent_ingress USING btree (status, received_at) WHERE (status = ANY (ARRAY['queued'::text, 'processing'::text]))",
    "CREATE INDEX IF NOT EXISTS agent_ingress_session_queue_idx ON agent_rt.agent_ingress USING btree (tenant_id, session_id, id) WHERE (status = 'queued'::text)",
    "CREATE INDEX IF NOT EXISTS agent_session_recent_idx ON agent_rt.agent_session USING btree (tenant_id, agent, updated_at DESC)",
    "CREATE INDEX IF NOT EXISTS agent_turn_session_idx ON agent_rt.agent_turn USING btree (tenant_id, session_id, started_at DESC)",
    "CREATE INDEX IF NOT EXISTS agent_turn_agent_started_idx ON agent_rt.agent_turn USING btree (tenant_id, agent, started_at)",
    "CREATE UNIQUE INDEX IF NOT EXISTS agent_case_live ON agent_rt.agent_case USING btree (tenant_id, agent, plugin, kind, key) WHERE (status = ANY (ARRAY['open'::text, 'waiting'::text, 'needs_human'::text]))",
    "CREATE INDEX IF NOT EXISTS agent_case_due ON agent_rt.agent_case USING btree (tenant_id, agent, wake_at) WHERE (status = ANY (ARRAY['open'::text, 'waiting'::text]))",
    "CREATE INDEX IF NOT EXISTS agent_case_chat ON agent_rt.agent_case USING btree (tenant_id, agent, channel, conversation_id) WHERE (status = 'waiting'::text)",
    "CREATE INDEX IF NOT EXISTS agent_case_recent ON agent_rt.agent_case USING btree (tenant_id, agent, updated_at DESC)",
    "CREATE INDEX IF NOT EXISTS agent_case_event_sent ON agent_rt.agent_case_event USING btree (at) WHERE (kind = 'sent'::text)",
];

/// Idempotent upgrade statements so existing pre-0009 databases also get new columns/constraints.
pub const UPGRADE_STATEMENTS: &[&str] = &[
    "ALTER TABLE agent_rt.agent_case ADD COLUMN IF NOT EXISTS pending jsonb",
    "ALTER TABLE agent_rt.agent_settings ADD COLUMN IF NOT EXISTS cases_enabled boolean",
    "ALTER TABLE agent_rt.agent_settings ADD COLUMN IF NOT EXISTS proactive_per_person_per_day integer",
    "ALTER TABLE agent_rt.agent_settings ADD COLUMN IF NOT EXISTS tokens_per_session_per_day bigint",
    "ALTER TABLE agent_rt.agent_settings ADD COLUMN IF NOT EXISTS tokens_per_day bigint",
    "ALTER TABLE agent_rt.agent_settings ADD COLUMN IF NOT EXISTS max_steps integer",
    "ALTER TABLE agent_rt.agent_settings ADD COLUMN IF NOT EXISTS max_output_tokens integer",
    "ALTER TABLE agent_rt.agent_settings ADD COLUMN IF NOT EXISTS max_turn_s double precision",
    "ALTER TABLE agent_rt.agent_settings ADD COLUMN IF NOT EXISTS max_turn_tokens integer",
    "ALTER TABLE agent_rt.agent_settings ADD COLUMN IF NOT EXISTS stop_after_repeats integer",
    "ALTER TABLE agent_rt.agent_settings ADD COLUMN IF NOT EXISTS error_streak_stop integer",
    "ALTER TABLE agent_rt.agent_settings ADD COLUMN IF NOT EXISTS compact_at double precision",
    "ALTER TABLE agent_rt.agent_settings ADD COLUMN IF NOT EXISTS keep_recent_ratio double precision",
    "ALTER TABLE agent_rt.agent_settings ADD COLUMN IF NOT EXISTS max_parallel_tools integer",
    "ALTER TABLE agent_rt.agent_settings ADD COLUMN IF NOT EXISTS max_tool_calls_per_step integer",
    "ALTER TABLE agent_rt.agent_model_entry ADD COLUMN IF NOT EXISTS window_tokens integer",
    "ALTER TABLE agent_rt.agent_model_settings ADD COLUMN IF NOT EXISTS window_tokens integer",
    "ALTER TABLE agent_rt.agent_turn DROP CONSTRAINT IF EXISTS agent_turn_stop",
    "ALTER TABLE agent_rt.agent_turn ADD CONSTRAINT agent_turn_stop CHECK (stop = ANY (ARRAY['completed'::text, 'max_steps'::text, 'deadline'::text, 'budget'::text, 'loop'::text, 'graph'::text, 'error'::text]))",
    "ALTER TABLE agent_rt.agent_turn_event DROP CONSTRAINT IF EXISTS agent_turn_event_kind",
    "ALTER TABLE agent_rt.agent_turn_event ADD CONSTRAINT agent_turn_event_kind CHECK (kind = ANY (ARRAY['model_call'::text, 'tool_call'::text, 'compaction'::text, 'memory_flush'::text, 'repair'::text, 'model_retry'::text, 'guard'::text, 'inbox'::text, 'node'::text]))",
];

/// Normalizes PostgreSQL URLs that include a `+driver` scheme suffix (e.g. `postgresql+driver://...`)
/// into a standard `postgresql://...` URL accepted by `sqlx`.
pub fn libpq_url(raw: &str) -> anyhow::Result<String> {
    let trimmed = raw.trim();
    if let Some((scheme, after)) = trimmed.split_once("://") {
        if let Some((base, _driver)) = scheme.split_once('+') {
            if matches!(base.to_ascii_lowercase().as_str(), "postgresql" | "postgres") {
                let normalized = format!("postgresql://{after}");
                let parsed = Url::parse(&normalized).context("invalid PostgreSQL URL")?;
                return Ok(parsed.to_string());
            }
        }
    }
    let parsed = Url::parse(trimmed).context("invalid PostgreSQL URL")?;
    Ok(parsed.to_string())
}

fn quote_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

fn quote_literal(lit: &str) -> String {
    format!("'{}'", lit.replace('\'', "''"))
}

/// Creates the target database if missing, and revokes `CONNECT` on maintenance databases from PUBLIC.
pub async fn ensure_database(migration_url: &str) -> anyhow::Result<Vec<String>> {
    let normalized = libpq_url(migration_url)?;
    let mut url = Url::parse(&normalized).context("invalid migration database URL")?;
    let db_name = url
        .path()
        .trim_start_matches('/')
        .to_string();
    if db_name.is_empty() {
        bail!("{MIGRATION_URL_ENV} must name a database");
    }

    url.set_path("/postgres");
    let maintenance_url = url.to_string();
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&maintenance_url)
        .await
        .context("failed to connect to maintenance database `postgres`")?;

    let mut done = Vec::new();

    let exists: Option<i32> = sqlx::query("SELECT 1 FROM pg_database WHERE datname = $1")
        .bind(&db_name)
        .fetch_optional(&pool)
        .await?
        .map(|row| row.get(0));

    if exists.is_none() {
        let create_sql = format!("CREATE DATABASE {}", quote_ident(&db_name));
        sqlx::query(&create_sql).execute(&pool).await?;
        done.push(format!("created database {db_name}"));
    }

    for maint in MAINTENANCE_DATABASES {
        let revoke_sql = format!("REVOKE CONNECT ON DATABASE {} FROM PUBLIC", quote_ident(maint));
        match sqlx::query(&revoke_sql).execute(&pool).await {
            Ok(_) => done.push(format!("revoked CONNECT on {maint} from PUBLIC")),
            Err(sqlx::Error::Database(db_err))
                if db_err.code().as_deref() == Some("42501") =>
            {
                done.push(format!(
                    "could not revoke CONNECT on {maint} from PUBLIC (not its owner): ask the DBA"
                ));
            }
            Err(err) => return Err(err.into()),
        }
    }

    pool.close().await;
    Ok(done)
}

/// Applies the idempotent `agent_rt` baseline schema (`0001_baseline.sql`..`0009_turn_graph.sql`).
pub async fn apply_baseline_schema(pool: &PgPool) -> anyhow::Result<Vec<String>> {
    for stmt in BASELINE_STATEMENTS {
        sqlx::query(stmt)
            .execute(pool)
            .await
            .with_context(|| format!("failed executing baseline DDL: {}", stmt.lines().next().unwrap_or(stmt)))?;
    }
    for stmt in UPGRADE_STATEMENTS {
        sqlx::query(stmt)
            .execute(pool)
            .await
            .with_context(|| format!("failed executing upgrade DDL: {stmt}"))?;
    }
    Ok(vec![format!(
        "applied baseline schema {SCHEMA} (0001..0009)"
    )])
}

/// Creates or updates `agent_rt_app`, ensures database & `agent_rt` schema + tables exist, and grants
/// exact least-privilege permissions on core and plugin tables. Never returns the password.
pub async fn bootstrap_role(migration_url: &str, password: &str) -> anyhow::Result<Vec<String>> {
    if password.len() < MIN_PASSWORD_CHARS {
        bail!("{PASSWORD_ENV} must have at least {MIN_PASSWORD_CHARS} characters");
    }

    let mut done = ensure_database(migration_url).await?;
    let normalized = libpq_url(migration_url)?;
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&normalized)
        .await
        .context("failed to connect to migration database")?;

    done.extend(apply_baseline_schema(&pool).await?);

    let role_ident = quote_ident(RUNTIME_ROLE);
    let schema_ident = quote_ident(SCHEMA);

    let role_exists: Option<i32> = sqlx::query("SELECT 1 FROM pg_roles WHERE rolname = $1")
        .bind(RUNTIME_ROLE)
        .fetch_optional(&pool)
        .await?
        .map(|row| row.get(0));

    if role_exists.is_none() {
        let create_role = format!(
            "CREATE ROLE {role_ident} NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS"
        );
        sqlx::query(&create_role).execute(&pool).await?;
        done.push(format!("created role {RUNTIME_ROLE}"));
    }

    let alter_role = format!(
        "ALTER ROLE {role_ident} WITH LOGIN PASSWORD {}",
        quote_literal(password)
    );
    sqlx::query(&alter_role).execute(&pool).await?;
    done.push("set its password and LOGIN".to_string());

    let db_name: Option<String> = sqlx::query("SELECT current_database()")
        .fetch_optional(&pool)
        .await?
        .map(|row| row.get(0));

    if let Some(db) = db_name {
        let db_ident = quote_ident(&db);
        sqlx::query(&format!("REVOKE CONNECT ON DATABASE {db_ident} FROM PUBLIC"))
            .execute(&pool)
            .await?;
        sqlx::query(&format!("GRANT CONNECT ON DATABASE {db_ident} TO {role_ident}"))
            .execute(&pool)
            .await?;
        done.push(format!("granted CONNECT on database {db} to {RUNTIME_ROLE} only"));
    }

    sqlx::query(&format!("GRANT USAGE ON SCHEMA {schema_ident} TO {role_ident}"))
        .execute(&pool)
        .await?;

    let grants: &[(&[&str], &str)] = &[
        (DATA_TABLES, "SELECT, INSERT, UPDATE, DELETE"),
        (TRACE_TABLES, "SELECT, INSERT"),
        (READ_TABLES, "SELECT"),
    ];

    for (tables, rights) in grants {
        for table in *tables {
            let full = format!("{SCHEMA}.{table}");
            let found: bool = sqlx::query("SELECT to_regclass($1) IS NOT NULL")
                .bind(&full)
                .fetch_one(&pool)
                .await?
                .get(0);
            if !found {
                continue;
            }
            let grant_sql = format!(
                "GRANT {rights} ON {schema_ident}.{} TO {role_ident}",
                quote_ident(table)
            );
            sqlx::query(&grant_sql).execute(&pool).await?;
            done.push(format!("granted {rights} on {SCHEMA}.{table}"));
        }
    }

    sqlx::query(&format!(
        "GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA {schema_ident} TO {role_ident}"
    ))
    .execute(&pool)
    .await?;
    done.push(format!("granted USAGE, SELECT on the sequences of {SCHEMA}"));

    done.extend(grant_all_recorded_plugin_tables(&pool).await?);

    pool.close().await;
    Ok(done)
}

async fn grant_all_recorded_plugin_tables(pool: &PgPool) -> anyhow::Result<Vec<String>> {
    let found: bool = sqlx::query("SELECT to_regclass('agent_rt.agent_plugin_migration') IS NOT NULL")
        .fetch_one(pool)
        .await?
        .get(0);
    if !found {
        return Ok(Vec::new());
    }

    let prefixes: Vec<String> = sqlx::query("SELECT DISTINCT table_prefix FROM agent_rt.agent_plugin_migration")
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|row| row.get::<String, _>(0))
        .collect();

    let mut done = Vec::new();
    let schema_ident = quote_ident(SCHEMA);
    let role_ident = quote_ident(RUNTIME_ROLE);

    for prefix in prefixes {
        let tables: Vec<String> = sqlx::query(
            "SELECT tablename FROM pg_tables WHERE schemaname = $1 AND starts_with(tablename, $2)",
        )
        .bind(SCHEMA)
        .bind(&prefix)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|row| row.get::<String, _>(0))
        .collect();

        for table in tables {
            let sql = format!(
                "GRANT {PLUGIN_TABLE_RIGHTS} ON {schema_ident}.{} TO {role_ident}",
                quote_ident(&table)
            );
            sqlx::query(&sql).execute(pool).await?;
            done.push(format!("granted {PLUGIN_TABLE_RIGHTS} on {SCHEMA}.{table}"));
        }
    }

    Ok(done)
}

/// Validates a plugin table prefix (`^[a-z][a-z0-9]*_$` and not `agent_`, `pg_`).
pub fn validate_plugin_prefix(plugin_name: &str, prefix: &str) -> anyhow::Result<()> {
    if !prefix_pattern().is_match(prefix) {
        bail!("plugin {plugin_name}: invalid table prefix {prefix:?} (must match ^[a-z][a-z0-9]*_$)");
    }
    if RESERVED_PREFIXES
        .iter()
        .any(|reserved| prefix == *reserved || prefix.starts_with(reserved))
    {
        bail!("plugin {plugin_name}: prefix {prefix:?} is reserved");
    }
    Ok(())
}

/// Reads and validates `NNNN_*.sql` migration files from a plugin's migrations directory.
pub fn load_migration_files_from_dir(
    plugin_name: &str,
    dir: &Path,
    prefix: &str,
) -> anyhow::Result<Vec<(i32, String, String)>> {
    validate_plugin_prefix(plugin_name, prefix)?;
    if !dir.is_dir() {
        bail!(
            "plugin {plugin_name}: migrations folder {} is missing",
            dir.display()
        );
    }

    let mut paths: Vec<_> = fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("sql"))
        .collect();
    paths.sort();

    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| anyhow::anyhow!("plugin {plugin_name}: invalid migration filename"))?
            .to_string();
        let caps = file_pattern().captures(&name).ok_or_else(|| {
            anyhow::anyhow!("plugin {plugin_name}: {name}: name migration files NNNN_words.sql")
        })?;
        let version: i32 = caps[1].parse()?;
        let body = fs::read_to_string(&path)
            .with_context(|| format!("plugin {plugin_name}: failed reading {}", path.display()))?;
        validate_migration_sql(plugin_name, &name, &body, prefix)?;
        out.push((version, name, body));
    }

    for (idx, (version, _, _)) in out.iter().enumerate() {
        let expected = (idx as i32) + 1;
        if *version != expected {
            bail!(
                "plugin {plugin_name}: migration versions must run 0001, 0002 ... without gaps (got {version}, expected {expected})"
            );
        }
    }

    Ok(out)
}

fn validate_migration_sql(
    plugin_name: &str,
    filename: &str,
    body: &str,
    prefix: &str,
) -> anyhow::Result<()> {
    let outside: Vec<String> = created_table_pattern()
        .captures_iter(body)
        .filter_map(|caps| caps.get(1).map(|m| m.as_str().to_string()))
        .filter(|table| !table.starts_with(prefix))
        .collect();
    if !outside.is_empty() {
        bail!(
            "plugin {plugin_name}: {filename} creates tables without the prefix {prefix}: {outside:?}"
        );
    }
    Ok(())
}

/// Splits a PostgreSQL migration script into top-level executable statements,
/// respecting single/double quotes, line comments (`--`), block comments (`/* */`),
/// and dollar-quoted strings (`$$...$$` or `$tag$...$tag$`).
pub fn split_sql_statements(script: &str) -> Vec<String> {
    let bytes = script.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut start = 0;
    let mut statements = Vec::new();

    let mut in_single = false;
    let mut in_double = false;
    let mut in_line_comment = false;
    let mut block_comment_depth: usize = 0;
    let mut dollar_tag: Option<String> = None;

    while i < len {
        if in_line_comment {
            if bytes[i] == b'\n' {
                in_line_comment = false;
            }
            i += 1;
            continue;
        }
        if block_comment_depth > 0 {
            if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                block_comment_depth += 1;
                i += 2;
                continue;
            }
            if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                block_comment_depth -= 1;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if let Some(ref tag) = dollar_tag {
            if script[i..].starts_with(tag.as_str()) {
                i += tag.len();
                dollar_tag = None;
                continue;
            }
            i += 1;
            continue;
        }
        if in_single {
            if bytes[i] == b'\'' {
                if i + 1 < len && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if bytes[i] == b'"' {
                if i + 1 < len && bytes[i + 1] == b'"' {
                    i += 2;
                    continue;
                }
                in_double = false;
            }
            i += 1;
            continue;
        }

        // Normal SQL code
        if i + 1 < len && bytes[i] == b'-' && bytes[i + 1] == b'-' {
            in_line_comment = true;
            i += 2;
            continue;
        }
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            block_comment_depth = 1;
            i += 2;
            continue;
        }
        if bytes[i] == b'\'' {
            in_single = true;
            i += 1;
            continue;
        }
        if bytes[i] == b'"' {
            in_double = true;
            i += 1;
            continue;
        }
        if bytes[i] == b'$' {
            if let Some(tag) = parse_dollar_tag(&script[i..]) {
                i += tag.len();
                dollar_tag = Some(tag);
                continue;
            }
        }
        if bytes[i] == b';' {
            let chunk = script[start..i].trim();
            if has_sql_tokens(chunk) {
                statements.push(chunk.to_string());
            }
            start = i + 1;
        }
        i += 1;
    }

    let tail = script[start..].trim();
    if has_sql_tokens(tail) {
        statements.push(tail.to_string());
    }
    statements
}

fn parse_dollar_tag(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&b'$') {
        return None;
    }
    let mut j = 1;
    while j < bytes.len() {
        let b = bytes[j];
        if b == b'$' {
            return Some(s[..=j].to_string());
        }
        if !(b.is_ascii_alphanumeric() || b == b'_') {
            return None;
        }
        j += 1;
    }
    None
}

fn has_sql_tokens(chunk: &str) -> bool {
    for line in chunk.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() && !trimmed.starts_with("--") {
            return true;
        }
    }
    false
}

fn sha256_hex(content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    hex::encode(hasher.finalize())
}

/// Runs forward-only plugin SQL migrations inside schema `agent_rt`, recording each file in
/// `agent_rt.agent_plugin_migration` and granting `agent_rt_app` access to plugin tables.
#[derive(Debug, Clone)]
pub struct PostgresPluginDbMigrator {
    pool: PgPool,
}

impl PostgresPluginDbMigrator {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn latest_applied(&self, plugin: &str) -> anyhow::Result<i32> {
        let row = sqlx::query(
            "SELECT max(version) AS latest FROM agent_rt.agent_plugin_migration WHERE plugin = $1",
        )
        .bind(plugin)
        .fetch_one(&self.pool)
        .await?;
        let latest: Option<i32> = row.try_get("latest")?;
        Ok(latest.unwrap_or(0))
    }
}

#[async_trait]
impl PluginDbMigrator for PostgresPluginDbMigrator {
    async fn apply_plugin_migrations(
        &self,
        plugin_name: &str,
        prefix: &str,
        sql_files: &[(i32, String, String)],
    ) -> anyhow::Result<()> {
        validate_plugin_prefix(plugin_name, prefix)?;

        if sql_files.is_empty() {
            return Ok(());
        }

        let mut sorted: Vec<&(i32, String, String)> = sql_files.iter().collect();
        sorted.sort_by_key(|(v, _, _)| *v);

        for (idx, (version, name, body)) in sorted.iter().enumerate() {
            let expected = (idx as i32) + 1;
            if *version != expected {
                bail!(
                    "plugin {plugin_name}: migration versions must run 0001, 0002 ... without gaps (got {version}, expected {expected})"
                );
            }
            let caps = file_pattern().captures(name).ok_or_else(|| {
                anyhow::anyhow!("plugin {plugin_name}: {name}: name migration files NNNN_words.sql")
            })?;
            let parsed_ver: i32 = caps[1].parse()?;
            if parsed_ver != *version {
                bail!(
                    "plugin {plugin_name}: {name} filename version {parsed_ver} does not match {version}"
                );
            }
            validate_migration_sql(plugin_name, name, body, prefix)?;
        }

        let applied_rows = sqlx::query(
            "SELECT version, checksum FROM agent_rt.agent_plugin_migration WHERE plugin = $1",
        )
        .bind(plugin_name)
        .fetch_all(&self.pool)
        .await?;

        let mut applied: HashMap<i32, String> = HashMap::with_capacity(applied_rows.len());
        for row in applied_rows {
            let v: i32 = row.try_get("version")?;
            let c: String = row.try_get("checksum")?;
            applied.insert(v, c);
        }

        let schema_ident = quote_ident(SCHEMA);
        let role_ident = quote_ident(RUNTIME_ROLE);

        for (version, name, body) in sorted {
            let checksum = sha256_hex(body);
            if let Some(existing_checksum) = applied.get(version) {
                if *existing_checksum == checksum {
                    continue;
                }
                bail!(
                    "plugin {plugin_name}: {name} changed after it ran; add a new file instead of editing it"
                );
            }

            let mut tx = self.pool.begin().await?;
            sqlx::query(&format!("SET LOCAL search_path TO {schema_ident}"))
                .execute(&mut *tx)
                .await?;

            for stmt in split_sql_statements(body) {
                sqlx::query(&stmt)
                    .execute(&mut *tx)
                    .await
                    .with_context(|| format!("plugin {plugin_name}: failed running {name}"))?;
            }

            sqlx::query(
                "INSERT INTO agent_rt.agent_plugin_migration (plugin, version, name, checksum, table_prefix) \
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(plugin_name)
            .bind(*version)
            .bind(name)
            .bind(&checksum)
            .bind(prefix)
            .execute(&mut *tx)
            .await?;

            // Grant runtime role access to all tables matching this plugin's prefix if the role exists.
            let role_exists: Option<i32> =
                sqlx::query("SELECT 1 FROM pg_roles WHERE rolname = $1")
                    .bind(RUNTIME_ROLE)
                    .fetch_optional(&mut *tx)
                    .await?
                    .map(|row| row.get(0));

            if role_exists.is_some() {
                let tables: Vec<String> = sqlx::query(
                    "SELECT tablename FROM pg_tables WHERE schemaname = $1 AND starts_with(tablename, $2)",
                )
                .bind(SCHEMA)
                .bind(prefix)
                .fetch_all(&mut *tx)
                .await?
                .into_iter()
                .map(|row| row.get::<String, _>(0))
                .collect();

                for table in tables {
                    let grant_sql = format!(
                        "GRANT {PLUGIN_TABLE_RIGHTS} ON {schema_ident}.{} TO {role_ident}",
                        quote_ident(&table)
                    );
                    sqlx::query(&grant_sql).execute(&mut *tx).await?;
                }

                sqlx::query(&format!(
                    "GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA {schema_ident} TO {role_ident}"
                ))
                .execute(&mut *tx)
                .await?;
            }

            tx.commit().await?;
        }

        Ok(())
    }
}
