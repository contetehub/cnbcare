//! Runtime agent settings (`agent_settings.py` port) on `agent_rt.agent_settings`:
//! `PostgresAgentSettingsStore` (low-level DB CRUD) and `AgentSettingsStore` (implements
//! `agent_proto::RuntimeSettingsStore` + `show`, `patch`, `reset`, `tools`, `set_tool`).

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use agent_proto::{AgentRuntimeSettings, RuntimeSettingsStore, ToolSpecMeta};
use async_trait::async_trait;
use chrono_tz::Tz;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use thiserror::Error;
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::db::retrying;
use crate::profile::{fill_variables, Profile};

pub const REFRESH_S: f64 = 5.0;
pub const MAX_TEXT_CHARS: usize = 20_000;
pub const MAX_FAILURE_REPLY_CHARS: usize = 1000;
pub const MAX_VARIABLES: usize = 50;
pub const MAX_VARIABLE_CHARS: usize = 500;
pub const MIN_MEMORY_CHARS: usize = 100;
pub const MAX_PROACTIVE_PER_DAY: i32 = 20;
pub const DEFAULT_PROACTIVE_PER_DAY: i32 = 2;
pub const DEFAULT_TOKENS_PER_SESSION_PER_DAY: i64 = 2_000_000;
pub const DEFAULT_TOKENS_PER_DAY: i64 = 50_000_000;
pub const MEMORY_TOOL: &str = "memory";

fn variable_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z][a-z0-9_]{0,63}$").expect("valid regex"))
}

#[derive(Debug, Error)]
#[error("{message}")]
pub struct SettingsError {
    pub code: &'static str,
    pub message: String,
}

impl SettingsError {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: "invalid",
            message: message.into(),
        }
    }

    pub fn unknown_tool(message: impl Into<String>) -> Self {
        Self {
            code: "unknown_tool",
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CasesConfig {
    pub enabled: bool,
    pub per_person_per_day: i32,
}

impl Default for CasesConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            per_person_per_day: DEFAULT_PROACTIVE_PER_DAY,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenBudget {
    pub per_session_per_day: i64,
    pub per_day: i64,
}

impl Default for TokenBudget {
    fn default() -> Self {
        Self {
            per_session_per_day: DEFAULT_TOKENS_PER_SESSION_PER_DAY,
            per_day: DEFAULT_TOKENS_PER_DAY,
        }
    }
}

/// Raw row in `agent_rt.agent_settings`; `None` (and empty maps) fall back to the profile.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StoredAgentSettings {
    pub timezone: Option<String>,
    pub failure_reply: Option<String>,
    pub persona: Option<String>,
    pub rules: Option<String>,
    pub memory_enabled: Option<bool>,
    pub memory_agent_chars: Option<i32>,
    pub memory_user_chars: Option<i32>,
    pub cases_enabled: Option<bool>,
    pub proactive_per_person_per_day: Option<i32>,
    pub tokens_per_session_per_day: Option<i64>,
    pub tokens_per_day: Option<i64>,
    pub max_steps: Option<i32>,
    pub max_output_tokens: Option<i32>,
    pub max_turn_s: Option<f64>,
    pub max_turn_tokens: Option<i32>,
    pub stop_after_repeats: Option<i32>,
    pub error_streak_stop: Option<i32>,
    pub compact_at: Option<f64>,
    pub keep_recent_ratio: Option<f64>,
    pub max_parallel_tools: Option<i32>,
    pub max_tool_calls_per_step: Option<i32>,
    pub variables: BTreeMap<String, String>,
    pub tools: BTreeMap<String, bool>,
    pub version: i32,
    pub updated_by: Option<String>,
}

impl StoredAgentSettings {
    pub fn is_empty(&self) -> bool {
        self.variables.is_empty()
            && self.tools.is_empty()
            && self.timezone.is_none()
            && self.failure_reply.is_none()
            && self.persona.is_none()
            && self.rules.is_none()
            && self.memory_enabled.is_none()
            && self.memory_agent_chars.is_none()
            && self.memory_user_chars.is_none()
            && self.cases_enabled.is_none()
            && self.proactive_per_person_per_day.is_none()
            && self.tokens_per_session_per_day.is_none()
            && self.tokens_per_day.is_none()
            && self.max_steps.is_none()
            && self.max_output_tokens.is_none()
            && self.max_turn_s.is_none()
            && self.max_turn_tokens.is_none()
            && self.stop_after_repeats.is_none()
            && self.error_streak_stop.is_none()
            && self.compact_at.is_none()
            && self.keep_recent_ratio.is_none()
            && self.max_parallel_tools.is_none()
            && self.max_tool_calls_per_step.is_none()
    }
}

#[derive(Debug, Clone)]
pub struct EffectiveAgent {
    pub profile: Profile,
    pub disabled_tools: BTreeSet<String>,
    pub sources: BTreeMap<String, &'static str>,
    pub version: i32,
    pub cases: CasesConfig,
    pub budget: TokenBudget,
}

impl EffectiveAgent {
    pub fn to_runtime_settings(&self, stored: &StoredAgentSettings) -> AgentRuntimeSettings {
        let mut variables = Map::new();
        for (k, v) in &self.profile.agent.variables {
            variables.insert(k.clone(), Value::String(v.clone()));
        }
        let mut tools = Map::new();
        for (k, v) in &stored.tools {
            tools.insert(k.clone(), Value::Bool(*v));
        }

        AgentRuntimeSettings {
            timezone: self.profile.agent.timezone.clone(),
            failure_reply: self.profile.agent.failure_reply.clone(),
            variables,
            persona: self.profile.agent.system_prompt.clone(),
            rules: self.profile.agent.rules.clone(),
            memory_enabled: self.profile.memory.enabled,
            memory_agent_chars: self.profile.memory.agent_chars,
            memory_user_chars: self.profile.memory.user_chars,
            tools,
            version: self.version,
            cases_enabled: self.cases.enabled,
            proactive_per_person_per_day: self.cases.per_person_per_day,
            tokens_per_session_per_day: Some(self.budget.per_session_per_day),
            tokens_per_day: Some(self.budget.per_day),
            max_steps: self.profile.loop_section.max_steps,
            max_output_tokens: self.profile.loop_section.max_output_tokens,
            max_turn_s: Some(self.profile.loop_section.max_turn_s),
            max_turn_tokens: self.profile.loop_section.max_turn_tokens,
            stop_after_repeats: self.profile.loop_section.stop_after_repeats.unwrap_or(10),
            error_streak_stop: self.profile.loop_section.error_streak_stop.unwrap_or(5),
            compact_at: self.profile.context.compact_at,
            keep_recent_ratio: self.profile.context.keep_recent_ratio,
            max_parallel_tools: self.profile.guards.max_parallel_tools,
            max_tool_calls_per_step: self.profile.guards.max_tool_calls_per_step,
        }
    }
}

/// Resolves stored overrides over a base `Profile` (database > profile field by field).
pub fn resolve_agent(
    profile: &Profile,
    stored: Option<&StoredAgentSettings>,
    core_tools: &[String],
) -> anyhow::Result<EffectiveAgent> {
    let default_stored = StoredAgentSettings::default();
    let stored = stored.unwrap_or(&default_stored);
    let mut laid = profile.clone();
    let mut sources: BTreeMap<String, &'static str> = BTreeMap::new();

    if let Some(ref tz) = stored.timezone {
        laid.agent.timezone = tz.clone();
        sources.insert("timezone".into(), "db");
    } else {
        sources.insert("timezone".into(), "profile");
    }

    if let Some(ref fr) = stored.failure_reply {
        laid.agent.failure_reply = fr.clone();
        sources.insert("failure_reply".into(), "db");
    } else {
        sources.insert("failure_reply".into(), "profile");
    }

    let mut variables = profile.agent.variables.clone();
    for (k, v) in &stored.variables {
        variables.insert(k.clone(), v.clone());
    }
    laid.agent.variables = variables.clone();
    sources.insert(
        "variables".into(),
        if stored.variables.is_empty() {
            "profile"
        } else {
            "db"
        },
    );

    sources.insert(
        "persona".into(),
        if stored.persona.is_some() {
            "db"
        } else {
            "profile"
        },
    );
    if stored.persona.is_some() || !stored.variables.is_empty() {
        let raw = stored
            .persona
            .as_deref()
            .unwrap_or_else(|| {
                if !profile.agent.persona_template.is_empty() {
                    profile.agent.persona_template.as_str()
                } else {
                    profile.agent.system_prompt.as_str()
                }
            });
        laid.agent.system_prompt = fill_variables(raw, &variables, "persona")?;
    }

    sources.insert(
        "rules".into(),
        if stored.rules.is_some() {
            "db"
        } else {
            "profile"
        },
    );
    if stored.rules.is_some() || !stored.variables.is_empty() {
        let raw = stored
            .rules
            .as_deref()
            .unwrap_or_else(|| {
                if !profile.agent.rules_template.is_empty() {
                    profile.agent.rules_template.as_str()
                } else {
                    profile.agent.rules.as_str()
                }
            });
        laid.agent.rules = fill_variables(raw, &variables, "rules")?;
    }

    let mut effective_tools: Vec<String> = profile
        .agent
        .tools
        .iter()
        .filter(|name| *stored.tools.get(name.as_str()).unwrap_or(&true))
        .cloned()
        .collect();
    for core in core_tools {
        if !profile.agent.tools.contains(core) && *stored.tools.get(core.as_str()).unwrap_or(&false)
        {
            effective_tools.push(core.clone());
        }
    }
    laid.agent.tools = effective_tools;

    if let Some(enabled) = stored.memory_enabled {
        laid.memory.enabled = enabled;
        sources.insert("memory_enabled".into(), "db");
    } else {
        sources.insert("memory_enabled".into(), "profile");
    }
    if let Some(c) = stored.memory_agent_chars {
        laid.memory.agent_chars = c as usize;
        sources.insert("memory_agent_chars".into(), "db");
    } else {
        sources.insert("memory_agent_chars".into(), "profile");
    }
    if let Some(c) = stored.memory_user_chars {
        laid.memory.user_chars = c as usize;
        sources.insert("memory_user_chars".into(), "db");
    } else {
        sources.insert("memory_user_chars".into(), "profile");
    }

    // Loop / context / guard limit overrides
    apply_limit_i32(
        stored.max_steps,
        "max_steps",
        &mut sources,
        |v| laid.loop_section.max_steps = v as usize,
    );
    apply_limit_i32(
        stored.max_output_tokens,
        "max_output_tokens",
        &mut sources,
        |v| laid.loop_section.max_output_tokens = v as u32,
    );
    apply_limit_f64(
        stored.max_turn_s,
        "max_turn_s",
        &mut sources,
        |v| laid.loop_section.max_turn_s = v,
    );
    apply_limit_i32(
        stored.max_turn_tokens,
        "max_turn_tokens",
        &mut sources,
        |v| laid.loop_section.max_turn_tokens = Some(v as i64),
    );
    apply_limit_i32(
        stored.stop_after_repeats,
        "stop_after_repeats",
        &mut sources,
        |v| laid.loop_section.stop_after_repeats = Some(v as usize),
    );
    apply_limit_i32(
        stored.error_streak_stop,
        "error_streak_stop",
        &mut sources,
        |v| laid.loop_section.error_streak_stop = Some(v as usize),
    );
    apply_limit_f64(
        stored.compact_at,
        "compact_at",
        &mut sources,
        |v| laid.context.compact_at = v,
    );
    apply_limit_f64(
        stored.keep_recent_ratio,
        "keep_recent_ratio",
        &mut sources,
        |v| laid.context.keep_recent_ratio = v,
    );
    apply_limit_i32(
        stored.max_parallel_tools,
        "max_parallel_tools",
        &mut sources,
        |v| laid.guards.max_parallel_tools = v as usize,
    );
    apply_limit_i32(
        stored.max_tool_calls_per_step,
        "max_tool_calls_per_step",
        &mut sources,
        |v| laid.guards.max_tool_calls_per_step = v as usize,
    );

    // Cross-field validation (e.g. stop_after_repeats > last repeat_threshold)
    laid.validate()?;

    let core_set: BTreeSet<&str> = core_tools.iter().map(String::as_str).collect();
    let disabled_tools: BTreeSet<String> = stored
        .tools
        .iter()
        .filter(|(name, on)| !**on && !core_set.contains(name.as_str()))
        .map(|(name, _)| name.clone())
        .collect();

    sources.insert(
        "cases_enabled".into(),
        if stored.cases_enabled.is_some() {
            "db"
        } else {
            "profile"
        },
    );
    sources.insert(
        "proactive_per_person_per_day".into(),
        if stored.proactive_per_person_per_day.is_some() {
            "db"
        } else {
            "profile"
        },
    );
    let cases = CasesConfig {
        enabled: stored.cases_enabled.unwrap_or(false),
        per_person_per_day: stored
            .proactive_per_person_per_day
            .unwrap_or(DEFAULT_PROACTIVE_PER_DAY),
    };

    sources.insert(
        "tokens_per_session_per_day".into(),
        if stored.tokens_per_session_per_day.is_some() {
            "db"
        } else {
            "profile"
        },
    );
    sources.insert(
        "tokens_per_day".into(),
        if stored.tokens_per_day.is_some() {
            "db"
        } else {
            "profile"
        },
    );
    let budget = TokenBudget {
        per_session_per_day: stored
            .tokens_per_session_per_day
            .unwrap_or(DEFAULT_TOKENS_PER_SESSION_PER_DAY),
        per_day: stored.tokens_per_day.unwrap_or(DEFAULT_TOKENS_PER_DAY),
    };

    Ok(EffectiveAgent {
        profile: laid,
        disabled_tools,
        sources,
        version: stored.version,
        cases,
        budget,
    })
}

fn apply_limit_i32<F: FnOnce(i32)>(
    val: Option<i32>,
    key: &str,
    sources: &mut BTreeMap<String, &'static str>,
    apply: F,
) {
    if let Some(v) = val {
        sources.insert(key.into(), "db");
        apply(v);
    } else {
        sources.insert(key.into(), "profile");
    }
}

fn apply_limit_f64<F: FnOnce(f64)>(
    val: Option<f64>,
    key: &str,
    sources: &mut BTreeMap<String, &'static str>,
    apply: F,
) {
    if let Some(v) = val {
        sources.insert(key.into(), "db");
        apply(v);
    } else {
        sources.insert(key.into(), "profile");
    }
}

// ============================================================================
// PostgresAgentSettingsStore (Low-level DB access on `agent_rt.agent_settings`)
// ============================================================================

#[derive(Debug, Clone)]
pub struct PostgresAgentSettingsStore {
    pool: PgPool,
    agent: String,
}

impl PostgresAgentSettingsStore {
    pub fn new(pool: PgPool, agent: impl Into<String>) -> Self {
        Self {
            pool,
            agent: agent.into(),
        }
    }

    pub async fn get_for(
        &self,
        tenant_id: &str,
        agent: &str,
    ) -> anyhow::Result<Option<StoredAgentSettings>> {
        let pool = &self.pool;
        let row = retrying("load agent settings", || async {
            sqlx::query(
                "SELECT timezone, failure_reply, persona, rules, memory_enabled, \
                 memory_agent_chars, memory_user_chars, variables, tools, \
                 cases_enabled, proactive_per_person_per_day, \
                 tokens_per_session_per_day, tokens_per_day, \
                 max_steps, max_output_tokens, max_turn_s, max_turn_tokens, \
                 stop_after_repeats, error_streak_stop, compact_at, keep_recent_ratio, \
                 max_parallel_tools, max_tool_calls_per_step, \
                 version, updated_by \
                 FROM agent_rt.agent_settings \
                 WHERE tenant_id = $1 AND agent = $2",
            )
            .bind(tenant_id)
            .bind(agent)
            .fetch_optional(pool)
            .await
        })
        .await?;

        let Some(r) = row else {
            return Ok(None);
        };

        let vars_json: Value = r.try_get("variables")?;
        let tools_json: Value = r.try_get("tools")?;

        let mut variables = BTreeMap::new();
        if let Value::Object(map) = vars_json {
            for (k, v) in map {
                if let Value::String(s) = v {
                    variables.insert(k, s);
                }
            }
        }
        let mut tools = BTreeMap::new();
        if let Value::Object(map) = tools_json {
            for (k, v) in map {
                if let Value::Bool(b) = v {
                    tools.insert(k, b);
                }
            }
        }

        Ok(Some(StoredAgentSettings {
            timezone: r.try_get("timezone")?,
            failure_reply: r.try_get("failure_reply")?,
            persona: r.try_get("persona")?,
            rules: r.try_get("rules")?,
            memory_enabled: r.try_get("memory_enabled")?,
            memory_agent_chars: r.try_get("memory_agent_chars")?,
            memory_user_chars: r.try_get("memory_user_chars")?,
            cases_enabled: r.try_get("cases_enabled")?,
            proactive_per_person_per_day: r.try_get("proactive_per_person_per_day")?,
            tokens_per_session_per_day: r.try_get("tokens_per_session_per_day")?,
            tokens_per_day: r.try_get("tokens_per_day")?,
            max_steps: r.try_get("max_steps")?,
            max_output_tokens: r.try_get("max_output_tokens")?,
            max_turn_s: r.try_get("max_turn_s")?,
            max_turn_tokens: r.try_get("max_turn_tokens")?,
            stop_after_repeats: r.try_get("stop_after_repeats")?,
            error_streak_stop: r.try_get("error_streak_stop")?,
            compact_at: r.try_get("compact_at")?,
            keep_recent_ratio: r.try_get("keep_recent_ratio")?,
            max_parallel_tools: r.try_get("max_parallel_tools")?,
            max_tool_calls_per_step: r.try_get("max_tool_calls_per_step")?,
            variables,
            tools,
            version: r.try_get("version")?,
            updated_by: r.try_get("updated_by")?,
        }))
    }

    pub async fn get(&self, tenant_id: &str) -> anyhow::Result<Option<StoredAgentSettings>> {
        self.get_for(tenant_id, &self.agent).await
    }

    pub async fn version_for(&self, tenant_id: &str, agent: &str) -> anyhow::Result<i32> {
        let pool = &self.pool;
        let row = retrying("agent settings version", || async {
            sqlx::query(
                "SELECT version FROM agent_rt.agent_settings WHERE tenant_id = $1 AND agent = $2",
            )
            .bind(tenant_id)
            .bind(agent)
            .fetch_optional(pool)
            .await
        })
        .await?;
        match row {
            None => Ok(0),
            Some(r) => Ok(r.try_get("version")?),
        }
    }

    pub async fn version(&self, tenant_id: &str) -> anyhow::Result<i32> {
        self.version_for(tenant_id, &self.agent).await
    }

    pub async fn save_for(
        &self,
        tenant_id: &str,
        agent: &str,
        settings: &StoredAgentSettings,
    ) -> anyhow::Result<StoredAgentSettings> {
        let vars_val = serde_json::to_value(&settings.variables)?;
        let tools_val = serde_json::to_value(&settings.tools)?;
        let pool = &self.pool;

        let version: i32 = retrying("save agent settings", || async {
            let row = sqlx::query(
                "INSERT INTO agent_rt.agent_settings ( \
                    tenant_id, agent, timezone, failure_reply, persona, rules, \
                    memory_enabled, memory_agent_chars, memory_user_chars, \
                    cases_enabled, proactive_per_person_per_day, \
                    tokens_per_session_per_day, tokens_per_day, \
                    variables, tools, updated_by, \
                    max_steps, max_output_tokens, max_turn_s, max_turn_tokens, \
                    stop_after_repeats, error_streak_stop, compact_at, keep_recent_ratio, \
                    max_parallel_tools, max_tool_calls_per_step \
                 ) VALUES ( \
                    $1, $2, $3, $4, $5, $6, \
                    $7, $8, $9, \
                    $10, $11, \
                    $12, $13, \
                    $14, $15, $16, \
                    $17, $18, $19, $20, \
                    $21, $22, $23, $24, \
                    $25, $26 \
                 ) ON CONFLICT (tenant_id, agent) DO UPDATE SET \
                    timezone = EXCLUDED.timezone, \
                    failure_reply = EXCLUDED.failure_reply, \
                    persona = EXCLUDED.persona, \
                    rules = EXCLUDED.rules, \
                    memory_enabled = EXCLUDED.memory_enabled, \
                    memory_agent_chars = EXCLUDED.memory_agent_chars, \
                    memory_user_chars = EXCLUDED.memory_user_chars, \
                    cases_enabled = EXCLUDED.cases_enabled, \
                    proactive_per_person_per_day = EXCLUDED.proactive_per_person_per_day, \
                    tokens_per_session_per_day = EXCLUDED.tokens_per_session_per_day, \
                    tokens_per_day = EXCLUDED.tokens_per_day, \
                    variables = EXCLUDED.variables, \
                    tools = EXCLUDED.tools, \
                    updated_by = EXCLUDED.updated_by, \
                    max_steps = EXCLUDED.max_steps, \
                    max_output_tokens = EXCLUDED.max_output_tokens, \
                    max_turn_s = EXCLUDED.max_turn_s, \
                    max_turn_tokens = EXCLUDED.max_turn_tokens, \
                    stop_after_repeats = EXCLUDED.stop_after_repeats, \
                    error_streak_stop = EXCLUDED.error_streak_stop, \
                    compact_at = EXCLUDED.compact_at, \
                    keep_recent_ratio = EXCLUDED.keep_recent_ratio, \
                    max_parallel_tools = EXCLUDED.max_parallel_tools, \
                    max_tool_calls_per_step = EXCLUDED.max_tool_calls_per_step, \
                    version = agent_rt.agent_settings.version + 1, \
                    updated_at = now() \
                 RETURNING version",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(&settings.timezone)
            .bind(&settings.failure_reply)
            .bind(&settings.persona)
            .bind(&settings.rules)
            .bind(settings.memory_enabled)
            .bind(settings.memory_agent_chars)
            .bind(settings.memory_user_chars)
            .bind(settings.cases_enabled)
            .bind(settings.proactive_per_person_per_day)
            .bind(settings.tokens_per_session_per_day)
            .bind(settings.tokens_per_day)
            .bind(&vars_val)
            .bind(&tools_val)
            .bind(&settings.updated_by)
            .bind(settings.max_steps)
            .bind(settings.max_output_tokens)
            .bind(settings.max_turn_s)
            .bind(settings.max_turn_tokens)
            .bind(settings.stop_after_repeats)
            .bind(settings.error_streak_stop)
            .bind(settings.compact_at)
            .bind(settings.keep_recent_ratio)
            .bind(settings.max_parallel_tools)
            .bind(settings.max_tool_calls_per_step)
            .fetch_one(pool)
            .await?;
            row.try_get("version")
        })
        .await?;

        let mut saved = settings.clone();
        saved.version = version;
        Ok(saved)
    }

    pub async fn save(
        &self,
        tenant_id: &str,
        settings: &StoredAgentSettings,
    ) -> anyhow::Result<StoredAgentSettings> {
        self.save_for(tenant_id, &self.agent, settings).await
    }
}

// ============================================================================
// High-Level AgentSettingsStore (implements `RuntimeSettingsStore` + patch/reset/toggles)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolToggleInfo {
    pub name: String,
    pub description: String,
    pub source: String,
    pub enabled: bool,
    pub default: bool,
    pub stored: bool,
}

#[derive(Debug)]
struct CachedEffective {
    effective: EffectiveAgent,
    stored: StoredAgentSettings,
    seen_version: Option<i32>,
    checked_at: Option<Instant>,
}

/// High-level runtime settings store implementing `agent_proto::RuntimeSettingsStore` with
/// version-checked caching, `show`, `patch`, `reset`, and tool toggles (`tools`, `set_tool`).
pub struct AgentSettingsStore {
    profile: Profile,
    db: PostgresAgentSettingsStore,
    tenant_id: String,
    core_tools: Vec<(String, String)>,
    memory_description: String,
    refresh_interval: Duration,
    cache: Mutex<CachedEffective>,
    writing: Mutex<()>,
}

impl AgentSettingsStore {
    pub fn new(
        pool: PgPool,
        profile: Profile,
        tenant_id: impl Into<String>,
        core_tools: Vec<(String, String)>,
    ) -> Self {
        let agent = profile.agent.name.clone();
        let core_names: Vec<String> = core_tools.iter().map(|(n, _)| n.clone()).collect();
        let initial_effective = resolve_agent(&profile, None, &core_names)
            .expect("validated profile resolves with empty stored settings");
        Self {
            db: PostgresAgentSettingsStore::new(pool, agent),
            profile,
            tenant_id: tenant_id.into(),
            core_tools,
            memory_description: "Save or update persistent notes about the agent or user."
                .to_string(),
            refresh_interval: Duration::from_secs_f64(REFRESH_S),
            cache: Mutex::new(CachedEffective {
                effective: initial_effective,
                stored: StoredAgentSettings::default(),
                seen_version: None,
                checked_at: None,
            }),
            writing: Mutex::new(()),
        }
    }

    pub fn with_memory_description(mut self, desc: impl Into<String>) -> Self {
        self.memory_description = desc.into();
        self
    }

    pub fn with_refresh_interval(mut self, interval: Duration) -> Self {
        self.refresh_interval = interval;
        self
    }

    fn core_tool_names(&self) -> Vec<String> {
        self.core_tools.iter().map(|(n, _)| n.clone()).collect()
    }

    pub async fn refresh(&self, force: bool) -> anyhow::Result<bool> {
        let mut guard = self.cache.lock().await;
        if !force {
            if let Some(checked) = guard.checked_at {
                if checked.elapsed() < self.refresh_interval {
                    return Ok(false);
                }
            }
        }
        let ver = self.db.version(&self.tenant_id).await?;
        let mut changed = false;
        if force || guard.seen_version != Some(ver) {
            let stored = self.db.get(&self.tenant_id).await?.unwrap_or_default();
            let core_names = self.core_tool_names();
            let effective = match resolve_agent(&self.profile, Some(&stored), &core_names) {
                Ok(eff) => eff,
                Err(err) => {
                    warn!(error = %err, "stored agent settings ignored; falling back to profile");
                    resolve_agent(&self.profile, None, &core_names)?
                }
            };
            changed = guard.seen_version != Some(stored.version);
            guard.seen_version = Some(stored.version);
            guard.stored = stored;
            guard.effective = effective;
        }
        guard.checked_at = Some(Instant::now());
        Ok(changed)
    }

    pub async fn effective(&self) -> EffectiveAgent {
        let guard = self.cache.lock().await;
        guard.effective.clone()
    }

    /// Returns the JSON payload matching `/v1/admin/settings`.
    pub async fn show(&self) -> anyhow::Result<Value> {
        let stored = self.db.get(&self.tenant_id).await?.unwrap_or_default();
        let core_names = self.core_tool_names();
        let effective = resolve_agent(&self.profile, Some(&stored), &core_names)?;

        let mut merged_vars = self.profile.agent.variables.clone();
        for (k, v) in &stored.variables {
            merged_vars.insert(k.clone(), v.clone());
        }

        let persona = stored.persona.clone().unwrap_or_else(|| {
            if !self.profile.agent.persona_template.is_empty() {
                self.profile.agent.persona_template.clone()
            } else {
                self.profile.agent.system_prompt.clone()
            }
        });
        let rules = stored.rules.clone().unwrap_or_else(|| {
            if !self.profile.agent.rules_template.is_empty() {
                self.profile.agent.rules_template.clone()
            } else {
                self.profile.agent.rules.clone()
            }
        });

        Ok(json!({
            "timezone": effective.profile.agent.timezone,
            "failure_reply": effective.profile.agent.failure_reply,
            "variables": merged_vars,
            "persona": persona,
            "rules": rules,
            "memory_enabled": effective.profile.memory.enabled,
            "memory_agent_chars": effective.profile.memory.agent_chars,
            "memory_user_chars": effective.profile.memory.user_chars,
            "cases_enabled": effective.cases.enabled,
            "proactive_per_person_per_day": effective.cases.per_person_per_day,
            "tokens_per_session_per_day": effective.budget.per_session_per_day,
            "tokens_per_day": effective.budget.per_day,
            "max_steps": effective.profile.loop_section.max_steps,
            "max_output_tokens": effective.profile.loop_section.max_output_tokens,
            "max_turn_s": effective.profile.loop_section.max_turn_s,
            "max_turn_tokens": effective.profile.loop_section.max_turn_tokens,
            "stop_after_repeats": effective.profile.loop_section.stop_after_repeats,
            "error_streak_stop": effective.profile.loop_section.error_streak_stop,
            "compact_at": effective.profile.context.compact_at,
            "keep_recent_ratio": effective.profile.context.keep_recent_ratio,
            "max_parallel_tools": effective.profile.guards.max_parallel_tools,
            "max_tool_calls_per_step": effective.profile.guards.max_tool_calls_per_step,
            "sources": effective.sources,
            "stored": !stored.is_empty(),
            "version": stored.version,
            "updated_by": stored.updated_by,
        }))
    }

    /// Applies a partial JSON patch to `agent_rt.agent_settings`.
    /// A JSON `null` value clears that field back to the profile default; omitted keys stay unchanged.
    pub async fn patch(
        &self,
        changes: &Map<String, Value>,
        by: Option<&str>,
    ) -> anyhow::Result<Value> {
        let _write_lock = self.writing.lock().await;
        let mut next = self.db.get(&self.tenant_id).await?.unwrap_or_default();
        let mut changed_names = Vec::new();

        for (key, val) in changes {
            match key.as_str() {
                "timezone" => {
                    next.timezone = parse_opt_str(val, "timezone")?;
                    if let Some(ref tz) = next.timezone {
                        Tz::from_str(tz).map_err(|_| {
                            SettingsError::invalid(format!("unknown time zone {tz:?}"))
                        })?;
                    }
                    changed_names.push("timezone");
                }
                "failure_reply" => {
                    next.failure_reply = parse_opt_str(val, "failure_reply")?;
                    if let Some(ref s) = next.failure_reply {
                        if s.chars().count() > MAX_FAILURE_REPLY_CHARS {
                            return Err(SettingsError::invalid(format!(
                                "the reply holds at most {MAX_FAILURE_REPLY_CHARS} characters"
                            ))
                            .into());
                        }
                    }
                    changed_names.push("failure_reply");
                }
                "persona" => {
                    next.persona = parse_opt_str(val, "persona")?;
                    if let Some(ref s) = next.persona {
                        if s.chars().count() > MAX_TEXT_CHARS {
                            return Err(SettingsError::invalid(format!(
                                "the persona hold at most {MAX_TEXT_CHARS} characters"
                            ))
                            .into());
                        }
                    }
                    changed_names.push("persona");
                }
                "rules" => {
                    next.rules = parse_opt_str(val, "rules")?;
                    if let Some(ref s) = next.rules {
                        if s.chars().count() > MAX_TEXT_CHARS {
                            return Err(SettingsError::invalid(format!(
                                "the rules hold at most {MAX_TEXT_CHARS} characters"
                            ))
                            .into());
                        }
                    }
                    changed_names.push("rules");
                }
                "memory_enabled" => {
                    next.memory_enabled = parse_opt_bool(val, "memory_enabled")?;
                    changed_names.push("memory_enabled");
                }
                "memory_agent_chars" => {
                    next.memory_agent_chars = parse_opt_i32(val, "memory_agent_chars")?;
                    check_i32_range(
                        "memory_agent_chars",
                        next.memory_agent_chars,
                        MIN_MEMORY_CHARS as i32,
                        MAX_TEXT_CHARS as i32,
                    )?;
                    changed_names.push("memory_agent_chars");
                }
                "memory_user_chars" => {
                    next.memory_user_chars = parse_opt_i32(val, "memory_user_chars")?;
                    check_i32_range(
                        "memory_user_chars",
                        next.memory_user_chars,
                        MIN_MEMORY_CHARS as i32,
                        MAX_TEXT_CHARS as i32,
                    )?;
                    changed_names.push("memory_user_chars");
                }
                "cases_enabled" => {
                    next.cases_enabled = parse_opt_bool(val, "cases_enabled")?;
                    changed_names.push("cases_enabled");
                }
                "proactive_per_person_per_day" => {
                    next.proactive_per_person_per_day =
                        parse_opt_i32(val, "proactive_per_person_per_day")?;
                    check_i32_range(
                        "proactive_per_person_per_day",
                        next.proactive_per_person_per_day,
                        1,
                        MAX_PROACTIVE_PER_DAY,
                    )?;
                    changed_names.push("proactive_per_person_per_day");
                }
                "tokens_per_session_per_day" => {
                    next.tokens_per_session_per_day =
                        parse_opt_i64(val, "tokens_per_session_per_day")?;
                    check_i64_range(
                        "tokens_per_session_per_day",
                        next.tokens_per_session_per_day,
                        10_000,
                        100_000_000,
                    )?;
                    changed_names.push("tokens_per_session_per_day");
                }
                "tokens_per_day" => {
                    next.tokens_per_day = parse_opt_i64(val, "tokens_per_day")?;
                    check_i64_range("tokens_per_day", next.tokens_per_day, 100_000, 2_000_000_000)?;
                    changed_names.push("tokens_per_day");
                }
                "max_steps" => {
                    next.max_steps = parse_opt_i32(val, "max_steps")?;
                    check_i32_range("max_steps", next.max_steps, 1, 50)?;
                    changed_names.push("max_steps");
                }
                "max_output_tokens" => {
                    next.max_output_tokens = parse_opt_i32(val, "max_output_tokens")?;
                    check_i32_range("max_output_tokens", next.max_output_tokens, 64, 32_768)?;
                    changed_names.push("max_output_tokens");
                }
                "max_turn_s" => {
                    next.max_turn_s = parse_opt_f64(val, "max_turn_s")?;
                    check_f64_range("max_turn_s", next.max_turn_s, 10.0, 1800.0)?;
                    changed_names.push("max_turn_s");
                }
                "max_turn_tokens" => {
                    next.max_turn_tokens = parse_opt_i32(val, "max_turn_tokens")?;
                    check_i32_range("max_turn_tokens", next.max_turn_tokens, 1_000, 10_000_000)?;
                    changed_names.push("max_turn_tokens");
                }
                "stop_after_repeats" => {
                    next.stop_after_repeats = parse_opt_i32(val, "stop_after_repeats")?;
                    check_i32_range("stop_after_repeats", next.stop_after_repeats, 2, 50)?;
                    changed_names.push("stop_after_repeats");
                }
                "error_streak_stop" => {
                    next.error_streak_stop = parse_opt_i32(val, "error_streak_stop")?;
                    check_i32_range("error_streak_stop", next.error_streak_stop, 2, 50)?;
                    changed_names.push("error_streak_stop");
                }
                "compact_at" => {
                    next.compact_at = parse_opt_f64(val, "compact_at")?;
                    check_f64_range("compact_at", next.compact_at, 0.3, 0.95)?;
                    changed_names.push("compact_at");
                }
                "keep_recent_ratio" => {
                    next.keep_recent_ratio = parse_opt_f64(val, "keep_recent_ratio")?;
                    check_f64_range("keep_recent_ratio", next.keep_recent_ratio, 0.0, 0.6)?;
                    changed_names.push("keep_recent_ratio");
                }
                "max_parallel_tools" => {
                    next.max_parallel_tools = parse_opt_i32(val, "max_parallel_tools")?;
                    check_i32_range("max_parallel_tools", next.max_parallel_tools, 1, 32)?;
                    changed_names.push("max_parallel_tools");
                }
                "max_tool_calls_per_step" => {
                    next.max_tool_calls_per_step = parse_opt_i32(val, "max_tool_calls_per_step")?;
                    check_i32_range(
                        "max_tool_calls_per_step",
                        next.max_tool_calls_per_step,
                        1,
                        64,
                    )?;
                    changed_names.push("max_tool_calls_per_step");
                }
                "variables" => {
                    next.variables = merge_variables(&next.variables, val)?;
                    changed_names.push("variables");
                }
                _ => {}
            }
        }

        next.updated_by = by.map(str::to_string);
        self.save_checked(next, &changed_names).await?;
        drop(_write_lock);
        self.show().await
    }

    /// Resets all stored overrides back to profile defaults (keeping the row so `version` advances).
    pub async fn reset(&self, by: Option<&str>) -> anyhow::Result<Value> {
        let _write_lock = self.writing.lock().await;
        let cleared = StoredAgentSettings {
            updated_by: by.map(str::to_string),
            ..StoredAgentSettings::default()
        };
        self.save_checked(cleared, &["all"]).await?;
        drop(_write_lock);
        self.show().await
    }

    /// Lists all core, memory, and plugin tools along with their toggle state.
    pub async fn tools(&self, plugin_tools: &[ToolSpecMeta]) -> anyhow::Result<Value> {
        let stored = self.db.get(&self.tenant_id).await?.unwrap_or_default();
        let mut shown = Vec::new();
        let core_names: BTreeSet<&str> = self.core_tools.iter().map(|(n, _)| n.as_str()).collect();

        for (name, desc) in &self.core_tools {
            let default_on = self.profile.agent.tools.contains(name);
            let enabled = *stored.tools.get(name).unwrap_or(&default_on);
            shown.push(format_tool(
                name,
                desc,
                "core",
                enabled,
                default_on,
                stored.tools.contains_key(name),
            ));
        }

        let mem_default = self.profile.memory.enabled;
        let mem_enabled = stored.memory_enabled.unwrap_or(mem_default);
        shown.push(format_tool(
            MEMORY_TOOL,
            &self.memory_description,
            "core",
            mem_enabled,
            mem_default,
            stored.memory_enabled.is_some(),
        ));

        for spec in plugin_tools {
            if core_names.contains(spec.name.as_str()) {
                continue;
            }
            let enabled = *stored.tools.get(&spec.name).unwrap_or(&true);
            shown.push(format_tool(
                &spec.name,
                &spec.description,
                "plugin",
                enabled,
                true,
                stored.tools.contains_key(&spec.name),
            ));
        }

        Ok(json!({
            "tools": shown,
            "version": stored.version,
        }))
    }

    /// Toggles a tool on/off (`Some(true/false)`) or resets it to its default (`None`).
    pub async fn set_tool(
        &self,
        name: &str,
        enabled: Option<bool>,
        plugin_tools: &[ToolSpecMeta],
        by: Option<&str>,
    ) -> anyhow::Result<Value> {
        let _write_lock = self.writing.lock().await;
        let mut current = self.db.get(&self.tenant_id).await?.unwrap_or_default();

        if name == MEMORY_TOOL {
            current.memory_enabled = enabled;
            current.updated_by = by.map(str::to_string);
            self.save_checked(current, &["tool memory"]).await?;
            drop(_write_lock);
            return self.tools(plugin_tools).await;
        }

        let mut known: BTreeSet<&str> = self.core_tools.iter().map(|(n, _)| n.as_str()).collect();
        for k in current.tools.keys() {
            known.insert(k.as_str());
        }
        for spec in plugin_tools {
            known.insert(spec.name.as_str());
        }
        if !known.contains(name) {
            return Err(SettingsError::unknown_tool(format!(
                "no tool {name:?} (is its plugin on?)"
            ))
            .into());
        }

        match enabled {
            Some(flag) => {
                current.tools.insert(name.to_string(), flag);
            }
            None => {
                current.tools.remove(name);
            }
        }
        current.updated_by = by.map(str::to_string);
        let label = format!("tool {name}");
        self.save_checked(current, &[label.as_str()]).await?;
        drop(_write_lock);
        self.tools(plugin_tools).await
    }

    async fn save_checked(
        &self,
        new: StoredAgentSettings,
        changed: &[&str],
    ) -> anyhow::Result<()> {
        let core_names = self.core_tool_names();
        resolve_agent(&self.profile, Some(&new), &core_names)
            .map_err(|err| SettingsError::invalid(err.to_string()))?;
        let saved = self.db.save(&self.tenant_id, &new).await?;
        info!(
            version = saved.version,
            changed = %changed.join(", "),
            "agent settings changed"
        );
        self.refresh(true).await?;
        Ok(())
    }
}

#[async_trait]
impl RuntimeSettingsStore for AgentSettingsStore {
    async fn load(&self, tenant_id: &str, agent: &str) -> anyhow::Result<AgentRuntimeSettings> {
        let stored = self.db.get_for(tenant_id, agent).await?.unwrap_or_default();
        let core_names = self.core_tool_names();
        let effective = match resolve_agent(&self.profile, Some(&stored), &core_names) {
            Ok(eff) => eff,
            Err(err) => {
                warn!(error = %err, "stored agent settings invalid; falling back to profile");
                resolve_agent(&self.profile, None, &core_names)?
            }
        };
        Ok(effective.to_runtime_settings(&stored))
    }
}

fn format_tool(
    name: &str,
    description: &str,
    source: &str,
    enabled: bool,
    default: bool,
    stored: bool,
) -> ToolToggleInfo {
    let first = description
        .trim()
        .split("\n\n")
        .next()
        .unwrap_or("")
        .replace('\n', " ");
    let clipped: String = first.chars().take(300).collect();
    ToolToggleInfo {
        name: name.to_string(),
        description: clipped,
        source: source.to_string(),
        enabled,
        default,
        stored,
    }
}

fn merge_variables(
    current: &BTreeMap<String, String>,
    val: &Value,
) -> anyhow::Result<BTreeMap<String, String>> {
    if val.is_null() {
        return Ok(BTreeMap::new());
    }
    let Some(obj) = val.as_object() else {
        return Err(SettingsError::invalid("variables must be an object or null").into());
    };
    let mut merged = current.clone();
    let re = variable_name_re();
    for (name, v) in obj {
        if !re.is_match(name) {
            return Err(SettingsError::invalid(format!(
                "variable name {name:?}: use a-z, 0-9 and '_'"
            ))
            .into());
        }
        if v.is_null() {
            merged.remove(name);
        } else if let Some(s) = v.as_str() {
            let len = s.chars().count();
            if len == 0 || len > MAX_VARIABLE_CHARS {
                return Err(SettingsError::invalid(format!(
                    "variable {name}: 1 to {MAX_VARIABLE_CHARS} characters"
                ))
                .into());
            }
            merged.insert(name.clone(), s.to_string());
        } else {
            return Err(
                SettingsError::invalid(format!("variable {name} must be a string or null")).into(),
            );
        }
    }
    if merged.len() > MAX_VARIABLES {
        return Err(
            SettingsError::invalid(format!("at most {MAX_VARIABLES} variables")).into(),
        );
    }
    Ok(merged)
}

fn parse_opt_str(val: &Value, field: &str) -> anyhow::Result<Option<String>> {
    if val.is_null() {
        Ok(None)
    } else if let Some(s) = val.as_str() {
        Ok(Some(s.to_string()))
    } else {
        Err(SettingsError::invalid(format!("{field} must be a string or null")).into())
    }
}

fn parse_opt_bool(val: &Value, field: &str) -> anyhow::Result<Option<bool>> {
    if val.is_null() {
        Ok(None)
    } else if let Some(b) = val.as_bool() {
        Ok(Some(b))
    } else {
        Err(SettingsError::invalid(format!("{field} must be a boolean or null")).into())
    }
}

fn parse_opt_i32(val: &Value, field: &str) -> anyhow::Result<Option<i32>> {
    if val.is_null() {
        Ok(None)
    } else if let Some(n) = val.as_i64() {
        i32::try_from(n)
            .map(Some)
            .map_err(|_| SettingsError::invalid(format!("{field} is out of integer range")).into())
    } else {
        Err(SettingsError::invalid(format!("{field} must be an integer or null")).into())
    }
}

fn parse_opt_i64(val: &Value, field: &str) -> anyhow::Result<Option<i64>> {
    if val.is_null() {
        Ok(None)
    } else if let Some(n) = val.as_i64() {
        Ok(Some(n))
    } else {
        Err(SettingsError::invalid(format!("{field} must be an integer or null")).into())
    }
}

fn parse_opt_f64(val: &Value, field: &str) -> anyhow::Result<Option<f64>> {
    if val.is_null() {
        Ok(None)
    } else if let Some(n) = val.as_f64() {
        if !n.is_finite() {
            return Err(SettingsError::invalid(format!("{field} must be a finite number")).into());
        }
        Ok(Some(n))
    } else {
        Err(SettingsError::invalid(format!("{field} must be a number or null")).into())
    }
}

fn check_i32_range(field: &str, val: Option<i32>, low: i32, high: i32) -> anyhow::Result<()> {
    if let Some(v) = val {
        if !(low..=high).contains(&v) {
            return Err(
                SettingsError::invalid(format!("{field} is between {low} and {high}")).into(),
            );
        }
    }
    Ok(())
}

fn check_i64_range(field: &str, val: Option<i64>, low: i64, high: i64) -> anyhow::Result<()> {
    if let Some(v) = val {
        if !(low..=high).contains(&v) {
            return Err(
                SettingsError::invalid(format!("{field} is between {low} and {high}")).into(),
            );
        }
    }
    Ok(())
}

fn check_f64_range(field: &str, val: Option<f64>, low: f64, high: f64) -> anyhow::Result<()> {
    if let Some(v) = val {
        if !(low..=high).contains(&v) {
            return Err(
                SettingsError::invalid(format!("{field} is between {low} and {high}")).into(),
            );
        }
    }
    Ok(())
}
