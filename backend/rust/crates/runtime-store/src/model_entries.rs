//! Saved model entries (`model_entries.py` port) on `agent_rt.agent_model_entry`.

use agent_proto::{OpenAIDialect, Provider, ReasoningEffort};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};

use crate::db::retrying;

pub const MAX_ENTRIES: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelEntry {
    pub id: String,
    pub label: String,
    pub provider: Provider,
    pub model: String,
    pub base_url: Option<String>,
    pub reasoning: Option<ReasoningEffort>,
    pub dialect: Option<OpenAIDialect>,
    pub api_key_enc: Option<String>,
    pub window_tokens: Option<i64>,
}

pub fn provider_as_str(provider: Provider) -> &'static str {
    match provider {
        Provider::OpenaiCompatible => "openai-compatible",
        Provider::Anthropic => "anthropic",
    }
}

pub fn parse_provider(s: &str) -> Option<Provider> {
    match s {
        "openai-compatible" => Some(Provider::OpenaiCompatible),
        "anthropic" => Some(Provider::Anthropic),
        _ => None,
    }
}

pub fn reasoning_as_str(reasoning: ReasoningEffort) -> &'static str {
    match reasoning {
        ReasoningEffort::Off => "off",
        ReasoningEffort::Low => "low",
        ReasoningEffort::Medium => "medium",
        ReasoningEffort::High => "high",
    }
}

pub fn parse_reasoning(s: &str) -> Option<ReasoningEffort> {
    match s {
        "off" => Some(ReasoningEffort::Off),
        "low" => Some(ReasoningEffort::Low),
        "medium" => Some(ReasoningEffort::Medium),
        "high" => Some(ReasoningEffort::High),
        _ => None,
    }
}

pub fn dialect_as_str(dialect: OpenAIDialect) -> &'static str {
    match dialect {
        OpenAIDialect::Openai => "openai",
        OpenAIDialect::Deepseek => "deepseek",
    }
}

pub fn parse_dialect(s: &str) -> Option<OpenAIDialect> {
    match s {
        "openai" => Some(OpenAIDialect::Openai),
        "deepseek" => Some(OpenAIDialect::Deepseek),
        _ => None,
    }
}

/// CRUD store for `agent_rt.agent_model_entry`.
#[derive(Debug, Clone)]
pub struct PostgresModelEntryStore {
    pool: PgPool,
    agent: String,
}

impl PostgresModelEntryStore {
    pub fn new(pool: PgPool, agent: impl Into<String>) -> Self {
        Self {
            pool,
            agent: agent.into(),
        }
    }

    pub async fn list(&self, tenant_id: &str) -> anyhow::Result<Vec<ModelEntry>> {
        let pool = &self.pool;
        let agent = &self.agent;
        let rows = retrying("list models", || async {
            sqlx::query(
                "SELECT id, label, provider, model, base_url, reasoning, dialect, api_key_enc, window_tokens \
                 FROM agent_rt.agent_model_entry \
                 WHERE tenant_id = $1 AND agent = $2 ORDER BY created_at, id",
            )
            .bind(tenant_id)
            .bind(agent)
            .fetch_all(pool)
            .await
        })
        .await?;

        rows.into_iter().map(row_to_entry).collect()
    }

    pub async fn get(&self, tenant_id: &str, entry_id: &str) -> anyhow::Result<Option<ModelEntry>> {
        let pool = &self.pool;
        let agent = &self.agent;
        let row = retrying("load a model", || async {
            sqlx::query(
                "SELECT id, label, provider, model, base_url, reasoning, dialect, api_key_enc, window_tokens \
                 FROM agent_rt.agent_model_entry \
                 WHERE tenant_id = $1 AND agent = $2 AND id = $3",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(entry_id)
            .fetch_optional(pool)
            .await
        })
        .await?;

        row.map(row_to_entry).transpose()
    }

    pub async fn save(&self, tenant_id: &str, entry: &ModelEntry) -> anyhow::Result<()> {
        let pool = &self.pool;
        let agent = &self.agent;
        let provider = provider_as_str(entry.provider);
        let reasoning = entry.reasoning.map(reasoning_as_str);
        let dialect = entry.dialect.map(dialect_as_str);
        let window_tokens = entry.window_tokens.map(|w| w as i32);

        retrying("save a model", || async {
            sqlx::query(
                "INSERT INTO agent_rt.agent_model_entry \
                 (tenant_id, agent, id, label, provider, model, base_url, reasoning, dialect, api_key_enc, window_tokens) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) \
                 ON CONFLICT (tenant_id, agent, id) DO UPDATE SET \
                 label = EXCLUDED.label, provider = EXCLUDED.provider, model = EXCLUDED.model, \
                 base_url = EXCLUDED.base_url, reasoning = EXCLUDED.reasoning, dialect = EXCLUDED.dialect, \
                 api_key_enc = EXCLUDED.api_key_enc, window_tokens = EXCLUDED.window_tokens, updated_at = now()",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(&entry.id)
            .bind(&entry.label)
            .bind(provider)
            .bind(&entry.model)
            .bind(&entry.base_url)
            .bind(reasoning)
            .bind(dialect)
            .bind(&entry.api_key_enc)
            .bind(window_tokens)
            .execute(pool)
            .await
        })
        .await?;

        Ok(())
    }

    pub async fn delete(&self, tenant_id: &str, entry_id: &str) -> anyhow::Result<bool> {
        let pool = &self.pool;
        let agent = &self.agent;
        let done = retrying("delete a model", || async {
            sqlx::query(
                "DELETE FROM agent_rt.agent_model_entry \
                 WHERE tenant_id = $1 AND agent = $2 AND id = $3",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(entry_id)
            .execute(pool)
            .await
        })
        .await?;

        Ok(done.rows_affected() > 0)
    }
}

fn row_to_entry(r: sqlx::postgres::PgRow) -> anyhow::Result<ModelEntry> {
    let provider_str: String = r.try_get("provider")?;
    let provider = parse_provider(&provider_str)
        .ok_or_else(|| anyhow::anyhow!("unknown provider {provider_str:?} in agent_model_entry"))?;
    let reasoning_str: Option<String> = r.try_get("reasoning")?;
    let dialect_str: Option<String> = r.try_get("dialect")?;
    let window_tokens: Option<i32> = r.try_get("window_tokens")?;

    Ok(ModelEntry {
        id: r.try_get("id")?,
        label: r.try_get("label")?,
        provider,
        model: r.try_get("model")?,
        base_url: r.try_get("base_url")?,
        reasoning: reasoning_str.as_deref().and_then(parse_reasoning),
        dialect: dialect_str.as_deref().and_then(parse_dialect),
        api_key_enc: r.try_get("api_key_enc")?,
        window_tokens: window_tokens.map(|w| w as i64),
    })
}
