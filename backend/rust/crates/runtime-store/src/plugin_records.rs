//! PostgreSQL plugin KV records (`agent_rt.agent_plugin_record`, `plugins/records.py` port)
//! and plugin enabled/config state (`agent_rt.agent_plugin`, `plugins/state.py` port).

use agent_proto::PluginStorage;
use anyhow::bail;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};

use crate::db::retrying;

pub const MAX_KEY_CHARS: usize = 300;
pub const MAX_VALUE_BYTES: usize = 256 * 1024;
pub const MAX_LIST: usize = 1000;

fn check_key(key: &str) -> anyhow::Result<()> {
    let char_len = key.chars().count();
    if char_len == 0 || char_len > MAX_KEY_CHARS || key.contains('\0') {
        bail!("a key has 1 to {MAX_KEY_CHARS} characters and no NUL");
    }
    Ok(())
}

fn validate_value(key: &str, value: &Value) -> anyhow::Result<()> {
    check_key(key)?;
    if value.is_null() {
        bail!("store a value, not null; delete the key instead");
    }
    let encoded = serde_json::to_string(value)?;
    if encoded.contains("\\u0000") || encoded.contains('\0') {
        bail!("a stored value may not contain the NUL character");
    }
    if encoded.len() > MAX_VALUE_BYTES {
        bail!("a stored value may have at most {MAX_VALUE_BYTES} bytes as JSON");
    }
    Ok(())
}

fn clamp_limit(limit: usize) -> i64 {
    limit.clamp(1, MAX_LIST) as i64
}

/// Scoped per-(tenant, agent, plugin) key-value store implementing `agent_proto::PluginStorage`
/// backed by `agent_rt.agent_plugin_record`.
#[derive(Debug, Clone)]
pub struct PostgresPluginRecords {
    pool: PgPool,
    tenant_id: String,
    agent: String,
    plugin: String,
}

impl PostgresPluginRecords {
    pub fn new(
        pool: PgPool,
        tenant_id: impl Into<String>,
        agent: impl Into<String>,
        plugin: impl Into<String>,
    ) -> Self {
        Self {
            pool,
            tenant_id: tenant_id.into(),
            agent: agent.into(),
            plugin: plugin.into(),
        }
    }

    /// Creates a new `PostgresPluginRecords` handle scoped to another plugin on the same pool/tenant/agent.
    pub fn for_plugin(&self, plugin: impl Into<String>) -> Self {
        Self {
            pool: self.pool.clone(),
            tenant_id: self.tenant_id.clone(),
            agent: self.agent.clone(),
            plugin: plugin.into(),
        }
    }
}

#[async_trait]
impl PluginStorage for PostgresPluginRecords {
    async fn get(&self, key: &str) -> anyhow::Result<Option<Value>> {
        check_key(key)?;
        let pool = &self.pool;
        let tenant_id = &self.tenant_id;
        let agent = &self.agent;
        let plugin = &self.plugin;

        let row = retrying("load plugin record", || async {
            sqlx::query(
                "SELECT value FROM agent_rt.agent_plugin_record \
                 WHERE tenant_id = $1 AND agent = $2 AND plugin = $3 AND key = $4",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(plugin)
            .bind(key)
            .fetch_optional(pool)
            .await
        })
        .await?;

        match row {
            None => Ok(None),
            Some(r) => Ok(Some(r.try_get("value")?)),
        }
    }

    async fn put(&self, key: &str, value: &Value) -> anyhow::Result<()> {
        validate_value(key, value)?;
        let pool = &self.pool;
        let tenant_id = &self.tenant_id;
        let agent = &self.agent;
        let plugin = &self.plugin;

        retrying("save plugin record", || async {
            sqlx::query(
                "INSERT INTO agent_rt.agent_plugin_record (tenant_id, agent, plugin, key, value) \
                 VALUES ($1, $2, $3, $4, $5) \
                 ON CONFLICT (tenant_id, agent, plugin, key) DO UPDATE SET \
                 value = EXCLUDED.value, updated_at = clock_timestamp()",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(plugin)
            .bind(key)
            .bind(value)
            .execute(pool)
            .await
        })
        .await?;

        Ok(())
    }

    async fn delete(&self, key: &str) -> anyhow::Result<bool> {
        check_key(key)?;
        let pool = &self.pool;
        let tenant_id = &self.tenant_id;
        let agent = &self.agent;
        let plugin = &self.plugin;

        let row = retrying("delete plugin record", || async {
            sqlx::query(
                "DELETE FROM agent_rt.agent_plugin_record \
                 WHERE tenant_id = $1 AND agent = $2 AND plugin = $3 AND key = $4 \
                 RETURNING key",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(plugin)
            .bind(key)
            .fetch_optional(pool)
            .await
        })
        .await?;

        Ok(row.is_some())
    }

    async fn list(&self, prefix: &str, limit: usize) -> anyhow::Result<Vec<(String, Value)>> {
        let pool = &self.pool;
        let tenant_id = &self.tenant_id;
        let agent = &self.agent;
        let plugin = &self.plugin;
        let capped = clamp_limit(limit);

        let rows = retrying("list plugin records", || async {
            sqlx::query(
                "SELECT key, value FROM agent_rt.agent_plugin_record \
                 WHERE tenant_id = $1 AND agent = $2 AND plugin = $3 AND starts_with(key, $4) \
                 ORDER BY key LIMIT $5",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(plugin)
            .bind(prefix)
            .bind(capped)
            .fetch_all(pool)
            .await
        })
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push((r.try_get("key")?, r.try_get("value")?));
        }
        Ok(out)
    }
}

// ============================================================================
// PostgresPluginStateStore (`agent_rt.agent_plugin`, `plugins/state.py` port)
// ============================================================================

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginState {
    pub name: String,
    pub enabled: bool,
    pub config: Map<String, Value>,
    pub secrets_enc: Option<String>,
    pub install: Option<Map<String, Value>>,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PostgresPluginStateStore {
    pool: PgPool,
    agent: String,
}

impl PostgresPluginStateStore {
    pub fn new(pool: PgPool, agent: impl Into<String>) -> Self {
        Self {
            pool,
            agent: agent.into(),
        }
    }

    pub async fn list(&self, tenant_id: &str) -> anyhow::Result<Vec<PluginState>> {
        let pool = &self.pool;
        let agent = &self.agent;
        let rows = retrying("list plugin states", || async {
            sqlx::query(
                "SELECT name, enabled, config, secrets_enc, install, last_error \
                 FROM agent_rt.agent_plugin \
                 WHERE tenant_id = $1 AND agent = $2 ORDER BY name",
            )
            .bind(tenant_id)
            .bind(agent)
            .fetch_all(pool)
            .await
        })
        .await?;

        rows.into_iter().map(row_to_plugin_state).collect()
    }

    pub async fn get(&self, tenant_id: &str, name: &str) -> anyhow::Result<Option<PluginState>> {
        let pool = &self.pool;
        let agent = &self.agent;
        let row = retrying("load plugin state", || async {
            sqlx::query(
                "SELECT name, enabled, config, secrets_enc, install, last_error \
                 FROM agent_rt.agent_plugin \
                 WHERE tenant_id = $1 AND agent = $2 AND name = $3",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(name)
            .fetch_optional(pool)
            .await
        })
        .await?;

        row.map(row_to_plugin_state).transpose()
    }

    pub async fn save(&self, tenant_id: &str, state: &PluginState) -> anyhow::Result<()> {
        let config_val = Value::Object(state.config.clone());
        let install_val = state.install.clone().map(Value::Object);
        let pool = &self.pool;
        let agent = &self.agent;

        retrying("save plugin state", || async {
            sqlx::query(
                "INSERT INTO agent_rt.agent_plugin \
                 (tenant_id, agent, name, enabled, config, secrets_enc, install, last_error) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
                 ON CONFLICT (tenant_id, agent, name) DO UPDATE SET \
                 enabled = EXCLUDED.enabled, config = EXCLUDED.config, \
                 secrets_enc = EXCLUDED.secrets_enc, install = EXCLUDED.install, \
                 last_error = EXCLUDED.last_error, updated_at = clock_timestamp()",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(&state.name)
            .bind(state.enabled)
            .bind(&config_val)
            .bind(&state.secrets_enc)
            .bind(&install_val)
            .bind(&state.error)
            .execute(pool)
            .await
        })
        .await?;

        Ok(())
    }

    pub async fn delete(&self, tenant_id: &str, name: &str) -> anyhow::Result<()> {
        let pool = &self.pool;
        let agent = &self.agent;
        retrying("delete plugin state", || async {
            sqlx::query(
                "DELETE FROM agent_rt.agent_plugin \
                 WHERE tenant_id = $1 AND agent = $2 AND name = $3",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(name)
            .execute(pool)
            .await
        })
        .await?;
        Ok(())
    }

    pub async fn fingerprint(&self, tenant_id: &str) -> anyhow::Result<String> {
        let pool = &self.pool;
        let agent = &self.agent;
        let row = retrying("plugin state fingerprint", || async {
            sqlx::query(
                "SELECT COUNT(*)::bigint AS n, MAX(updated_at) AS latest \
                 FROM agent_rt.agent_plugin WHERE tenant_id = $1 AND agent = $2",
            )
            .bind(tenant_id)
            .bind(agent)
            .fetch_one(pool)
            .await
        })
        .await?;

        let n: i64 = row.try_get("n")?;
        let latest: Option<DateTime<Utc>> = row.try_get("latest")?;
        Ok(format!(
            "{n}:{}",
            latest.map(|dt| dt.to_rfc3339()).unwrap_or_default()
        ))
    }
}

fn row_to_plugin_state(r: sqlx::postgres::PgRow) -> anyhow::Result<PluginState> {
    let config_val: Value = r.try_get("config")?;
    let install_val: Option<Value> = r.try_get("install")?;
    Ok(PluginState {
        name: r.try_get("name")?,
        enabled: r.try_get("enabled")?,
        config: match config_val {
            Value::Object(map) => map,
            _ => Map::new(),
        },
        secrets_enc: r.try_get("secrets_enc")?,
        install: install_val.and_then(|v| match v {
            Value::Object(map) => Some(map),
            _ => None,
        }),
        error: r.try_get("last_error")?,
    })
}
