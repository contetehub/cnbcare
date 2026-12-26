//! PostgreSQL stores for sessions/messages, turn traces/token usage, agent memory, and admin activity
//! queries (`/v1/admin/sessions`, `/v1/admin/traces`, `/v1/admin/usage`) on schema `agent_rt`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use agent_proto::{
    Block, CompactionRecord, EventKind, MemoryBackend, MemoryKey, MemoryTarget, Message,
    SessionStore, StoredNotes, StoredPrompt, TokenUsagePort, TraceEvent, TraceStop, Tracer,
    TurnTrace, Usage,
};
use anyhow::Context;
use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Row};
use thiserror::Error;
use tracing::warn;
use uuid::Uuid;

use crate::db::{is_connection_error, retrying, sanitize_json_nul, RETRY_DELAY_MS};

pub const PAGE_SIZE: i64 = 30;
pub const MAX_PAGE: i64 = 10_000;
pub const MAX_DAYS: i32 = 90;
pub const SEARCH_CHARS: usize = 100;

#[derive(Debug, Error)]
#[error("session {session_id} belongs to another agent")]
pub struct SessionOwnerError {
    pub session_id: String,
    pub owner: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub session_id: String,
    pub agent: String,
    pub channel: Option<String>,
    pub user_id: Option<String>,
    pub message_count: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

// ============================================================================
// PostgresMemoryBackend (`agent_rt.agent_memory`)
// ============================================================================

#[derive(Debug, Clone)]
pub struct PostgresMemoryBackend {
    pool: PgPool,
}

impl PostgresMemoryBackend {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    fn target_and_user<'a>(key: &'a MemoryKey) -> (&'static str, &'a str) {
        match key.target {
            MemoryTarget::Agent => ("agent", ""),
            MemoryTarget::User => ("user", key.user_id.as_str()),
        }
    }
}

#[async_trait]
impl MemoryBackend for PostgresMemoryBackend {
    async fn load(&self, key: &MemoryKey) -> anyhow::Result<StoredNotes> {
        let (target, user_id) = Self::target_and_user(key);
        let pool = &self.pool;
        let row = retrying("load notes", || async {
            sqlx::query(
                "SELECT content, version FROM agent_rt.agent_memory \
                 WHERE tenant_id = $1 AND agent = $2 AND target = $3 AND user_id = $4",
            )
            .bind(&key.tenant_id)
            .bind(&key.agent)
            .bind(target)
            .bind(user_id)
            .fetch_optional(pool)
            .await
        })
        .await?;

        match row {
            None => Ok(StoredNotes::default()),
            Some(r) => Ok(StoredNotes {
                text: r.try_get("content")?,
                version: r.try_get("version")?,
            }),
        }
    }

    async fn save(
        &self,
        key: &MemoryKey,
        text: &str,
        expected_version: i32,
    ) -> anyhow::Result<bool> {
        let (target, user_id) = Self::target_and_user(key);
        let res = if expected_version == 0 {
            sqlx::query(
                "INSERT INTO agent_rt.agent_memory (tenant_id, agent, target, user_id, content, version) \
                 VALUES ($1, $2, $3, $4, $5, 1) ON CONFLICT DO NOTHING",
            )
            .bind(&key.tenant_id)
            .bind(&key.agent)
            .bind(target)
            .bind(user_id)
            .bind(text)
            .execute(&self.pool)
            .await
        } else {
            sqlx::query(
                "UPDATE agent_rt.agent_memory SET content = $5, version = version + 1, updated_at = now() \
                 WHERE tenant_id = $1 AND agent = $2 AND target = $3 AND user_id = $4 AND version = $6",
            )
            .bind(&key.tenant_id)
            .bind(&key.agent)
            .bind(target)
            .bind(user_id)
            .bind(text)
            .bind(expected_version)
            .execute(&self.pool)
            .await
        };

        match res {
            Ok(done) => Ok(done.rows_affected() == 1),
            Err(err) if is_connection_error(&err) => {
                warn!(error = %err, "save notes: connection error; reading back");
                tokio::time::sleep(Duration::from_millis(RETRY_DELAY_MS)).await;
                let stored = self.load(key).await?;
                Ok(stored.text == text && stored.version == expected_version + 1)
            }
            Err(err) => Err(err.into()),
        }
    }
}

// ============================================================================
// PostgresSessionStore (`agent_rt.agent_session`, `agent_rt.agent_message`)
// ============================================================================

#[derive(Debug, Clone)]
pub struct PostgresSessionStore {
    pool: PgPool,
    agent: String,
}

impl PostgresSessionStore {
    pub fn new(pool: PgPool, agent: impl Into<String>) -> Self {
        Self {
            pool,
            agent: agent.into(),
        }
    }

    pub fn agent(&self) -> &str {
        &self.agent
    }

    /// Creates the session row if missing or reads it; refuses sessions owned by another agent.
    pub async fn open_session(
        &self,
        tenant_id: &str,
        session_id: &str,
        channel: Option<&str>,
        user_id: Option<&str>,
    ) -> anyhow::Result<SessionInfo> {
        let pool = &self.pool;
        let agent = &self.agent;
        let info = retrying("open session", || async {
            let mut tx = pool.begin().await?;
            sqlx::query(
                "INSERT INTO agent_rt.agent_session (tenant_id, session_id, agent, channel, user_id) \
                 VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING",
            )
            .bind(tenant_id)
            .bind(session_id)
            .bind(agent)
            .bind(channel)
            .bind(user_id)
            .execute(&mut *tx)
            .await?;

            let row = sqlx::query(
                "SELECT session_id, agent, channel, user_id, message_count, created_at, updated_at \
                 FROM agent_rt.agent_session WHERE tenant_id = $1 AND session_id = $2",
            )
            .bind(tenant_id)
            .bind(session_id)
            .fetch_one(&mut *tx)
            .await?;

            tx.commit().await?;
            Ok(SessionInfo {
                session_id: row.try_get("session_id")?,
                agent: row.try_get("agent")?,
                channel: row.try_get("channel")?,
                user_id: row.try_get("user_id")?,
                message_count: row.try_get("message_count")?,
                created_at: row.try_get("created_at")?,
                updated_at: row.try_get("updated_at")?,
            })
        })
        .await?;

        if info.agent != self.agent {
            return Err(SessionOwnerError {
                session_id: session_id.to_string(),
                owner: Some(info.agent),
            }
            .into());
        }
        Ok(info)
    }

    pub async fn list_sessions(
        &self,
        tenant_id: &str,
        limit: i64,
    ) -> anyhow::Result<Vec<SessionInfo>> {
        let pool = &self.pool;
        let agent = &self.agent;
        let rows = retrying("list sessions", || async {
            sqlx::query(
                "SELECT session_id, agent, channel, user_id, message_count, created_at, updated_at \
                 FROM agent_rt.agent_session WHERE tenant_id = $1 AND agent = $2 \
                 ORDER BY updated_at DESC LIMIT $3",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(limit)
            .fetch_all(pool)
            .await
        })
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(SessionInfo {
                session_id: row.try_get("session_id")?,
                agent: row.try_get("agent")?,
                channel: row.try_get("channel")?,
                user_id: row.try_get("user_id")?,
                message_count: row.try_get("message_count")?,
                created_at: row.try_get("created_at")?,
                updated_at: row.try_get("updated_at")?,
            });
        }
        Ok(out)
    }
}

#[async_trait]
impl SessionStore for PostgresSessionStore {
    async fn load(&self, tenant_id: &str, session_id: &str) -> anyhow::Result<Vec<Message>> {
        let pool = &self.pool;
        let agent = &self.agent;
        let rows = retrying("load messages", || async {
            sqlx::query(
                "SELECT m.message FROM agent_rt.agent_message m \
                 JOIN agent_rt.agent_session s USING (tenant_id, session_id) \
                 WHERE m.tenant_id = $1 AND m.session_id = $2 AND s.agent = $3 \
                 ORDER BY m.seq",
            )
            .bind(tenant_id)
            .bind(session_id)
            .bind(agent)
            .fetch_all(pool)
            .await
        })
        .await?;

        let mut messages = Vec::with_capacity(rows.len());
        for row in rows {
            let val: Value = row.try_get("message")?;
            let msg: Message = serde_json::from_value(val)
                .context("failed to deserialize agent_message JSON")?;
            messages.push(msg);
        }
        Ok(messages)
    }

    async fn append(
        &self,
        tenant_id: &str,
        session_id: &str,
        message: &Message,
    ) -> anyhow::Result<()> {
        let uid = Uuid::new_v4();
        let raw_val = serde_json::to_value(message)?;
        let clean_val = sanitize_json_nul(raw_val);
        let pool = &self.pool;
        let agent = &self.agent;

        let owner_conflict = retrying("append message", || async {
            let mut tx = pool.begin().await?;

            let already = sqlx::query("SELECT 1 FROM agent_rt.agent_message WHERE uid = $1")
                .bind(uid)
                .fetch_optional(&mut *tx)
                .await?;
            if already.is_some() {
                tx.commit().await?;
                return Ok(false);
            }

            let seq_row = sqlx::query(
                "INSERT INTO agent_rt.agent_session (tenant_id, session_id, agent, message_count) \
                 VALUES ($1, $2, $3, 1) \
                 ON CONFLICT (tenant_id, session_id) DO UPDATE SET \
                 message_count = agent_rt.agent_session.message_count + 1, updated_at = now() \
                 WHERE agent_rt.agent_session.agent = EXCLUDED.agent \
                 RETURNING message_count",
            )
            .bind(tenant_id)
            .bind(session_id)
            .bind(agent)
            .fetch_optional(&mut *tx)
            .await?;

            let Some(row) = seq_row else {
                tx.rollback().await?;
                return Ok(true);
            };
            let seq: i32 = row.try_get("message_count")?;

            sqlx::query(
                "INSERT INTO agent_rt.agent_message (tenant_id, session_id, seq, uid, message) \
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(tenant_id)
            .bind(session_id)
            .bind(seq)
            .bind(uid)
            .bind(&clean_val)
            .execute(&mut *tx)
            .await?;

            tx.commit().await?;
            Ok(false)
        })
        .await?;

        if owner_conflict {
            return Err(SessionOwnerError {
                session_id: session_id.to_string(),
                owner: None,
            }
            .into());
        }
        Ok(())
    }

    async fn load_prompt(
        &self,
        tenant_id: &str,
        session_id: &str,
    ) -> anyhow::Result<Option<StoredPrompt>> {
        let pool = &self.pool;
        let agent = &self.agent;
        let row = retrying("load prompt", || async {
            sqlx::query(
                "SELECT prompt_text, prompt_fingerprint FROM agent_rt.agent_session \
                 WHERE tenant_id = $1 AND session_id = $2 AND agent = $3",
            )
            .bind(tenant_id)
            .bind(session_id)
            .bind(agent)
            .fetch_optional(pool)
            .await
        })
        .await?;

        match row {
            None => Ok(None),
            Some(r) => {
                let text: Option<String> = r.try_get("prompt_text")?;
                let fingerprint: Option<String> = r.try_get("prompt_fingerprint")?;
                match (text, fingerprint) {
                    (Some(text), Some(fingerprint)) => Ok(Some(StoredPrompt { text, fingerprint })),
                    _ => Ok(None),
                }
            }
        }
    }

    async fn save_prompt(
        &self,
        tenant_id: &str,
        session_id: &str,
        prompt: &StoredPrompt,
    ) -> anyhow::Result<()> {
        let pool = &self.pool;
        let agent = &self.agent;
        let saved = retrying("save prompt", || async {
            sqlx::query(
                "INSERT INTO agent_rt.agent_session (tenant_id, session_id, agent, prompt_text, prompt_fingerprint) \
                 VALUES ($1, $2, $3, $4, $5) \
                 ON CONFLICT (tenant_id, session_id) DO UPDATE SET \
                 prompt_text = EXCLUDED.prompt_text, \
                 prompt_fingerprint = EXCLUDED.prompt_fingerprint, \
                 updated_at = now() \
                 WHERE agent_rt.agent_session.agent = EXCLUDED.agent \
                 RETURNING 1",
            )
            .bind(tenant_id)
            .bind(session_id)
            .bind(agent)
            .bind(&prompt.text)
            .bind(&prompt.fingerprint)
            .fetch_optional(pool)
            .await
        })
        .await?;

        if saved.is_none() {
            return Err(SessionOwnerError {
                session_id: session_id.to_string(),
                owner: None,
            }
            .into());
        }
        Ok(())
    }

    async fn load_compaction(
        &self,
        tenant_id: &str,
        session_id: &str,
    ) -> anyhow::Result<Option<CompactionRecord>> {
        let pool = &self.pool;
        let agent = &self.agent;
        let row = retrying("load compaction", || async {
            sqlx::query(
                "SELECT summary, first_kept FROM agent_rt.agent_session \
                 WHERE tenant_id = $1 AND session_id = $2 AND agent = $3",
            )
            .bind(tenant_id)
            .bind(session_id)
            .bind(agent)
            .fetch_optional(pool)
            .await
        })
        .await?;

        match row {
            None => Ok(None),
            Some(r) => {
                let summary: Option<String> = r.try_get("summary")?;
                let first_kept: Option<i32> = r.try_get("first_kept")?;
                match (summary, first_kept) {
                    (Some(summary), Some(fk)) => Ok(Some(CompactionRecord {
                        summary,
                        first_kept: fk.max(0) as usize,
                    })),
                    _ => Ok(None),
                }
            }
        }
    }

    async fn save_compaction(
        &self,
        tenant_id: &str,
        session_id: &str,
        record: &CompactionRecord,
    ) -> anyhow::Result<()> {
        let pool = &self.pool;
        let agent = &self.agent;
        let first_kept = record.first_kept as i32;
        let rows = retrying("save compaction", || async {
            sqlx::query(
                "UPDATE agent_rt.agent_session \
                 SET summary = $4, first_kept = $5, updated_at = now() \
                 WHERE tenant_id = $1 AND session_id = $2 AND agent = $3",
            )
            .bind(tenant_id)
            .bind(session_id)
            .bind(agent)
            .bind(&record.summary)
            .bind(first_kept)
            .execute(pool)
            .await
        })
        .await?;

        if rows.rows_affected() != 1 {
            return Err(SessionOwnerError {
                session_id: session_id.to_string(),
                owner: None,
            }
            .into());
        }
        Ok(())
    }
}

// ============================================================================
// PostgresTracer (`agent_rt.agent_turn`, `agent_rt.agent_turn_event`)
// ============================================================================

#[derive(Clone)]
pub struct PostgresTracer {
    pool: PgPool,
    agent: String,
    model_fn: Arc<dyn Fn() -> String + Send + Sync>,
}

impl std::fmt::Debug for PostgresTracer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PostgresTracer")
            .field("agent", &self.agent)
            .finish()
    }
}

impl PostgresTracer {
    pub fn new(pool: PgPool, agent: impl Into<String>, model: impl Into<String>) -> Self {
        let model_name = model.into();
        Self {
            pool,
            agent: agent.into(),
            model_fn: Arc::new(move || model_name.clone()),
        }
    }

    pub fn with_model_fn(
        pool: PgPool,
        agent: impl Into<String>,
        model_fn: Arc<dyn Fn() -> String + Send + Sync>,
    ) -> Self {
        Self {
            pool,
            agent: agent.into(),
            model_fn,
        }
    }

    pub async fn last(
        &self,
        tenant_id: &str,
        session_id: &str,
    ) -> anyhow::Result<Option<TurnTrace>> {
        let pool = &self.pool;
        let agent = &self.agent;
        let res = retrying("load trace", || async {
            let row = sqlx::query(
                "SELECT turn_id, tenant_id, session_id, channel, user_id, started_at, duration_ms, \
                 stop, steps, error_kind, compactions, input_tokens, output_tokens, \
                 cache_read_tokens, cache_write_tokens, reasoning_tokens \
                 FROM agent_rt.agent_turn \
                 WHERE tenant_id = $1 AND session_id = $2 AND agent = $3 \
                 ORDER BY started_at DESC LIMIT 1",
            )
            .bind(tenant_id)
            .bind(session_id)
            .bind(agent)
            .fetch_optional(pool)
            .await?;

            let Some(r) = row else {
                return Ok(None);
            };
            let turn_uuid: Uuid = r.try_get("turn_id")?;
            let event_rows = sqlx::query(
                "SELECT kind, step, name, duration_ms, is_error, detail \
                 FROM agent_rt.agent_turn_event WHERE turn_id = $1 ORDER BY seq",
            )
            .bind(turn_uuid)
            .fetch_all(pool)
            .await?;

            let mut events = Vec::with_capacity(event_rows.len());
            for er in event_rows {
                let kind_str: String = er.try_get("kind")?;
                let duration_ms: i32 = er.try_get("duration_ms")?;
                events.push(TraceEvent {
                    kind: parse_event_kind(&kind_str),
                    step: er.try_get("step")?,
                    duration_s: (duration_ms as f64) / 1000.0,
                    name: er.try_get("name")?,
                    is_error: er.try_get("is_error")?,
                    detail: er.try_get("detail")?,
                });
            }

            let stop_str: String = r.try_get("stop")?;
            let duration_ms: i32 = r.try_get("duration_ms")?;
            let input_tokens: i32 = r.try_get("input_tokens")?;
            let output_tokens: i32 = r.try_get("output_tokens")?;
            let cache_read_tokens: i32 = r.try_get("cache_read_tokens")?;
            let cache_write_tokens: i32 = r.try_get("cache_write_tokens")?;
            let reasoning_tokens: i32 = r.try_get("reasoning_tokens")?;

            Ok(Some(TurnTrace {
                turn_id: turn_uuid.to_string(),
                tenant_id: r.try_get("tenant_id")?,
                session_id: r.try_get("session_id")?,
                user_id: r.try_get("user_id")?,
                channel: r.try_get("channel")?,
                started_at: r.try_get("started_at")?,
                duration_s: (duration_ms as f64) / 1000.0,
                stop: parse_trace_stop(&stop_str),
                steps: r.try_get("steps")?,
                usage: Usage {
                    input_tokens: input_tokens as i64,
                    output_tokens: output_tokens as i64,
                    cache_read_tokens: cache_read_tokens as i64,
                    cache_write_tokens: cache_write_tokens as i64,
                    reasoning_tokens: reasoning_tokens as i64,
                },
                compactions: r.try_get("compactions")?,
                error_kind: r.try_get("error_kind")?,
                events,
            }))
        })
        .await?;

        Ok(res)
    }
}

#[async_trait]
impl Tracer for PostgresTracer {
    async fn record(&self, trace: &TurnTrace) -> anyhow::Result<()> {
        let turn_uuid = Uuid::parse_str(&trace.turn_id).unwrap_or_else(|_| Uuid::new_v4());
        let model = (self.model_fn)();
        let stop_str = trace.stop.to_string();
        let error_kind: Option<String> = if trace.stop == TraceStop::Error {
            Some(
                trace
                    .error_kind
                    .clone()
                    .unwrap_or_else(|| "unknown".to_string()),
            )
        } else {
            None
        };
        let duration_ms = secs_to_ms(trace.duration_s);
        let input_tokens = clamp_i32(trace.usage.input_tokens);
        let output_tokens = clamp_i32(trace.usage.output_tokens);
        let cache_read_tokens = clamp_i32(trace.usage.cache_read_tokens);
        let cache_write_tokens = clamp_i32(trace.usage.cache_write_tokens);
        let reasoning_tokens = clamp_i32(trace.usage.reasoning_tokens);

        let prepared_events: Vec<(i32, String, i32, String, i32, bool, Value)> = trace
            .events
            .iter()
            .enumerate()
            .map(|(idx, ev)| {
                (
                    (idx as i32) + 1,
                    ev.kind.to_string(),
                    ev.step,
                    ev.name.clone(),
                    secs_to_ms(ev.duration_s),
                    ev.is_error,
                    sanitize_json_nul(ev.detail.clone()),
                )
            })
            .collect();

        let pool = &self.pool;
        let agent = &self.agent;
        retrying("record trace", || async {
            let mut tx = pool.begin().await?;
            let inserted = sqlx::query(
                "INSERT INTO agent_rt.agent_turn \
                 (turn_id, tenant_id, session_id, agent, model, channel, user_id, started_at, \
                  duration_ms, stop, steps, error_kind, compactions, input_tokens, output_tokens, \
                  cache_read_tokens, cache_write_tokens, reasoning_tokens) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18) \
                 ON CONFLICT (turn_id) DO NOTHING",
            )
            .bind(turn_uuid)
            .bind(&trace.tenant_id)
            .bind(&trace.session_id)
            .bind(agent)
            .bind(&model)
            .bind(&trace.channel)
            .bind(&trace.user_id)
            .bind(trace.started_at)
            .bind(duration_ms)
            .bind(&stop_str)
            .bind(trace.steps)
            .bind(&error_kind)
            .bind(trace.compactions)
            .bind(input_tokens)
            .bind(output_tokens)
            .bind(cache_read_tokens)
            .bind(cache_write_tokens)
            .bind(reasoning_tokens)
            .execute(&mut *tx)
            .await?;

            if inserted.rows_affected() == 0 {
                tx.commit().await?;
                return Ok(());
            }

            for (seq, kind, step, name, ev_ms, is_error, detail) in &prepared_events {
                sqlx::query(
                    "INSERT INTO agent_rt.agent_turn_event \
                     (turn_id, seq, kind, step, name, duration_ms, is_error, detail) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                )
                .bind(turn_uuid)
                .bind(*seq)
                .bind(kind)
                .bind(*step)
                .bind(name)
                .bind(*ev_ms)
                .bind(*is_error)
                .bind(detail)
                .execute(&mut *tx)
                .await?;
            }

            tx.commit().await?;
            Ok(())
        })
        .await?;

        Ok(())
    }
}

#[async_trait]
impl TokenUsagePort for PostgresTracer {
    async fn used_since(
        &self,
        tenant_id: &str,
        session_id: &str,
        since: DateTime<Utc>,
    ) -> anyhow::Result<(i64, i64)> {
        let pool = &self.pool;
        let agent = &self.agent;
        let row = retrying("count tokens", || async {
            sqlx::query(
                "SELECT \
                 COALESCE(SUM(input_tokens::bigint + output_tokens::bigint) FILTER (WHERE session_id = $2), 0)::bigint AS in_session, \
                 COALESCE(SUM(input_tokens::bigint + output_tokens::bigint), 0)::bigint AS total \
                 FROM agent_rt.agent_turn \
                 WHERE tenant_id = $1 AND agent = $3 AND started_at >= $4",
            )
            .bind(tenant_id)
            .bind(session_id)
            .bind(agent)
            .bind(since)
            .fetch_one(pool)
            .await
        })
        .await?;

        let in_session: i64 = row.try_get("in_session")?;
        let total: i64 = row.try_get("total")?;
        Ok((in_session, total))
    }
}

fn secs_to_ms(seconds: f64) -> i32 {
    if !seconds.is_finite() || seconds < 0.0 {
        return 0;
    }
    (seconds * 1000.0).round().clamp(0.0, i32::MAX as f64) as i32
}

fn clamp_i32(v: i64) -> i32 {
    v.clamp(0, i32::MAX as i64) as i32
}

fn parse_trace_stop(s: &str) -> TraceStop {
    match s {
        "completed" => TraceStop::Completed,
        "max_steps" => TraceStop::MaxSteps,
        "deadline" => TraceStop::Deadline,
        "budget" => TraceStop::Budget,
        "loop" => TraceStop::Loop,
        "graph" => TraceStop::Graph,
        _ => TraceStop::Error,
    }
}

fn parse_event_kind(s: &str) -> EventKind {
    match s {
        "model_call" => EventKind::ModelCall,
        "model_retry" => EventKind::ModelRetry,
        "tool_call" => EventKind::ToolCall,
        "guard" => EventKind::Guard,
        "inbox" => EventKind::Inbox,
        "compaction" => EventKind::Compaction,
        "memory_flush" => EventKind::MemoryFlush,
        "repair" => EventKind::Repair,
        _ => EventKind::Node,
    }
}

// ============================================================================
// Admin Activity Queries (`/v1/admin/sessions`, `/v1/admin/traces`, `/v1/admin/usage`)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminPage<T> {
    pub items: Vec<T>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminSessionSummary {
    pub session_id: String,
    pub channel: Option<String>,
    pub user_id: Option<String>,
    pub message_count: i32,
    pub compacted: bool,
    pub turns: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminMessageRow {
    pub role: agent_proto::Role,
    pub text: String,
    pub tools: Vec<String>,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminSessionDetail {
    pub session_id: String,
    pub channel: Option<String>,
    pub user_id: Option<String>,
    pub message_count: i32,
    pub turns: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub summary: Option<String>,
    pub messages: Vec<AdminMessageRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminTurnSummary {
    pub turn_id: String,
    pub session_id: String,
    pub channel: Option<String>,
    pub user_id: Option<String>,
    pub model: String,
    pub started_at: DateTime<Utc>,
    pub duration_ms: i32,
    pub stop: String,
    pub steps: i32,
    pub error_kind: Option<String>,
    pub input_tokens: i32,
    pub output_tokens: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminTraceEventRow {
    pub kind: String,
    pub step: i32,
    pub name: String,
    pub duration_ms: i32,
    pub is_error: bool,
    pub detail: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminTurnDetail {
    pub turn_id: String,
    pub session_id: String,
    pub channel: Option<String>,
    pub user_id: Option<String>,
    pub model: String,
    pub started_at: DateTime<Utc>,
    pub duration_ms: i32,
    pub stop: String,
    pub steps: i32,
    pub error_kind: Option<String>,
    pub input_tokens: i32,
    pub output_tokens: i32,
    pub compactions: i32,
    pub cache_read_tokens: i32,
    pub cache_write_tokens: i32,
    pub reasoning_tokens: i32,
    pub events: Vec<AdminTraceEventRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminUsageDay {
    pub day: String,
    pub turns: i64,
    pub failed: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdminUsageTotals {
    pub turns: i64,
    pub failed: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminUsageReport {
    pub today: Option<String>,
    pub days: Vec<AdminUsageDay>,
    pub all_time: AdminUsageTotals,
}

pub fn clamp_page(page: i64) -> i64 {
    page.clamp(0, MAX_PAGE)
}

pub fn like_pattern(search: &str) -> Option<String> {
    let trimmed: String = search.trim().chars().take(SEARCH_CHARS).collect();
    if trimmed.is_empty() {
        return None;
    }
    let escaped = trimmed
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    Some(format!("%{escaped}%"))
}

/// Read/admin queries for `/v1/admin/sessions`, `/v1/admin/traces`, and `/v1/admin/usage`.
#[derive(Debug, Clone)]
pub struct ActivityStore {
    pool: PgPool,
    tenant_id: String,
    agent: String,
    timezone: String,
}

impl ActivityStore {
    pub fn new(
        pool: PgPool,
        tenant_id: impl Into<String>,
        agent: impl Into<String>,
        timezone: impl Into<String>,
    ) -> Self {
        Self {
            pool,
            tenant_id: tenant_id.into(),
            agent: agent.into(),
            timezone: timezone.into(),
        }
    }

    pub async fn sessions(
        &self,
        channel: Option<&str>,
        search: &str,
        page: i64,
    ) -> anyhow::Result<AdminPage<AdminSessionSummary>> {
        let ch = channel.filter(|c| !c.is_empty());
        let pattern = like_pattern(search);
        let limit = PAGE_SIZE + 1;
        let offset = clamp_page(page) * PAGE_SIZE;

        let pool = &self.pool;
        let tenant_id = &self.tenant_id;
        let agent = &self.agent;

        let rows = retrying("list sessions", || async {
            sqlx::query(
                "SELECT s.session_id, s.channel, s.user_id, s.message_count, \
                 (s.summary IS NOT NULL) AS compacted, s.created_at, s.updated_at, \
                 COALESCE(t.turns, 0)::bigint AS turns, \
                 COALESCE(t.input_tokens, 0)::bigint AS input_tokens, \
                 COALESCE(t.output_tokens, 0)::bigint AS output_tokens \
                 FROM ( \
                     SELECT session_id, channel, user_id, message_count, summary, created_at, updated_at \
                     FROM agent_rt.agent_session \
                     WHERE tenant_id = $1 AND agent = $2 \
                     AND ($3::text IS NULL OR channel = $3) \
                     AND ($4::text IS NULL OR user_id ILIKE $4 ESCAPE '\\' OR session_id ILIKE $4 ESCAPE '\\') \
                     ORDER BY updated_at DESC, session_id LIMIT $5 OFFSET $6 \
                 ) s \
                 LEFT JOIN LATERAL ( \
                     SELECT COUNT(*)::bigint AS turns, \
                     COALESCE(SUM(input_tokens::bigint), 0)::bigint AS input_tokens, \
                     COALESCE(SUM(output_tokens::bigint), 0)::bigint AS output_tokens \
                     FROM agent_rt.agent_turn \
                     WHERE tenant_id = $1 AND agent = $2 AND session_id = s.session_id \
                 ) t ON TRUE \
                 ORDER BY s.updated_at DESC, s.session_id",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(ch)
            .bind(pattern.as_deref())
            .bind(limit)
            .bind(offset)
            .fetch_all(pool)
            .await
        })
        .await?;

        let has_more = rows.len() as i64 > PAGE_SIZE;
        let mut items = Vec::with_capacity(rows.len().min(PAGE_SIZE as usize));
        for r in rows.into_iter().take(PAGE_SIZE as usize) {
            items.push(AdminSessionSummary {
                session_id: r.try_get("session_id")?,
                channel: r.try_get("channel")?,
                user_id: r.try_get("user_id")?,
                message_count: r.try_get("message_count")?,
                compacted: r.try_get("compacted")?,
                turns: r.try_get("turns")?,
                input_tokens: r.try_get("input_tokens")?,
                output_tokens: r.try_get("output_tokens")?,
                created_at: r.try_get("created_at")?,
                updated_at: r.try_get("updated_at")?,
            });
        }
        Ok(AdminPage { items, has_more })
    }

    pub async fn session(&self, session_id: &str) -> anyhow::Result<Option<AdminSessionDetail>> {
        let pool = &self.pool;
        let tenant_id = &self.tenant_id;
        let agent = &self.agent;

        let res = retrying("load session", || async {
            let row = sqlx::query(
                "SELECT s.session_id, s.channel, s.user_id, s.message_count, s.summary, \
                 s.created_at, s.updated_at, \
                 COALESCE(t.turns, 0)::bigint AS turns, \
                 COALESCE(t.input_tokens, 0)::bigint AS input_tokens, \
                 COALESCE(t.output_tokens, 0)::bigint AS output_tokens \
                 FROM agent_rt.agent_session s \
                 LEFT JOIN LATERAL ( \
                     SELECT COUNT(*)::bigint AS turns, \
                     COALESCE(SUM(input_tokens::bigint), 0)::bigint AS input_tokens, \
                     COALESCE(SUM(output_tokens::bigint), 0)::bigint AS output_tokens \
                     FROM agent_rt.agent_turn \
                     WHERE tenant_id = $1 AND agent = $2 AND session_id = s.session_id \
                 ) t ON TRUE \
                 WHERE s.tenant_id = $1 AND s.agent = $2 AND s.session_id = $3",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(session_id)
            .fetch_optional(pool)
            .await?;

            let Some(r) = row else {
                return Ok(None);
            };

            let msg_rows = sqlx::query(
                "SELECT message, created_at FROM agent_rt.agent_message \
                 WHERE tenant_id = $1 AND session_id = $2 ORDER BY seq",
            )
            .bind(tenant_id)
            .bind(session_id)
            .fetch_all(pool)
            .await?;

            Ok(Some((r, msg_rows)))
        })
        .await?;

        let Some((r, msg_rows)) = res else {
            return Ok(None);
        };

        let mut messages = Vec::with_capacity(msg_rows.len());
        for mr in msg_rows {
            let val: Value = mr.try_get("message")?;
            let created_at: DateTime<Utc> = mr.try_get("created_at")?;
            let msg: Message = serde_json::from_value(val)?;
            let tools = msg
                .blocks
                .iter()
                .filter_map(|b| match b {
                    Block::ToolUse { name, .. } => Some(name.clone()),
                    _ => None,
                })
                .collect();
            messages.push(AdminMessageRow {
                role: msg.role,
                text: msg.text(),
                tools,
                at: created_at,
            });
        }

        Ok(Some(AdminSessionDetail {
            session_id: r.try_get("session_id")?,
            channel: r.try_get("channel")?,
            user_id: r.try_get("user_id")?,
            message_count: r.try_get("message_count")?,
            turns: r.try_get("turns")?,
            input_tokens: r.try_get("input_tokens")?,
            output_tokens: r.try_get("output_tokens")?,
            created_at: r.try_get("created_at")?,
            updated_at: r.try_get("updated_at")?,
            summary: r.try_get("summary")?,
            messages,
        }))
    }

    pub async fn delete_session(&self, session_id: &str) -> anyhow::Result<bool> {
        let deleted = self.delete_sessions(&[session_id.to_string()]).await?;
        Ok(deleted > 0)
    }

    pub async fn delete_sessions(&self, session_ids: &[String]) -> anyhow::Result<u64> {
        if session_ids.is_empty() {
            return Ok(0);
        }
        let pool = &self.pool;
        let tenant_id = &self.tenant_id;
        let agent = &self.agent;

        let count = retrying("delete sessions", || async {
            let mut tx = pool.begin().await?;
            sqlx::query(
                "DELETE FROM agent_rt.agent_ingress \
                 WHERE tenant_id = $1 AND agent = $2 AND session_id = ANY($3) \
                 AND status NOT IN ('queued', 'processing')",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(session_ids)
            .execute(&mut *tx)
            .await?;

            let res = sqlx::query(
                "DELETE FROM agent_rt.agent_session \
                 WHERE tenant_id = $1 AND agent = $2 AND session_id = ANY($3)",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(session_ids)
            .execute(&mut *tx)
            .await?;

            tx.commit().await?;
            Ok(res.rows_affected())
        })
        .await?;

        Ok(count)
    }

    pub async fn turns(
        &self,
        channel: Option<&str>,
        session_id: Option<&str>,
        errors_only: bool,
        page: i64,
    ) -> anyhow::Result<AdminPage<AdminTurnSummary>> {
        let ch = channel.filter(|c| !c.is_empty());
        let sid = session_id.filter(|s| !s.is_empty());
        let limit = PAGE_SIZE + 1;
        let offset = clamp_page(page) * PAGE_SIZE;

        let pool = &self.pool;
        let tenant_id = &self.tenant_id;
        let agent = &self.agent;

        let rows = retrying("list turns", || async {
            sqlx::query(
                "SELECT turn_id, session_id, channel, user_id, model, started_at, duration_ms, \
                 stop, steps, error_kind, input_tokens, output_tokens \
                 FROM agent_rt.agent_turn \
                 WHERE tenant_id = $1 AND agent = $2 \
                 AND ($3::text IS NULL OR channel = $3) \
                 AND ($4::text IS NULL OR session_id = $4) \
                 AND (NOT $5 OR stop <> 'completed') \
                 ORDER BY started_at DESC, turn_id LIMIT $6 OFFSET $7",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(ch)
            .bind(sid)
            .bind(errors_only)
            .bind(limit)
            .bind(offset)
            .fetch_all(pool)
            .await
        })
        .await?;

        let has_more = rows.len() as i64 > PAGE_SIZE;
        let mut items = Vec::with_capacity(rows.len().min(PAGE_SIZE as usize));
        for r in rows.into_iter().take(PAGE_SIZE as usize) {
            let turn_uuid: Uuid = r.try_get("turn_id")?;
            items.push(AdminTurnSummary {
                turn_id: turn_uuid.to_string(),
                session_id: r.try_get("session_id")?,
                channel: r.try_get("channel")?,
                user_id: r.try_get("user_id")?,
                model: r.try_get("model")?,
                started_at: r.try_get("started_at")?,
                duration_ms: r.try_get("duration_ms")?,
                stop: r.try_get("stop")?,
                steps: r.try_get("steps")?,
                error_kind: r.try_get("error_kind")?,
                input_tokens: r.try_get("input_tokens")?,
                output_tokens: r.try_get("output_tokens")?,
            });
        }
        Ok(AdminPage { items, has_more })
    }

    pub async fn turn(&self, turn_id: &str) -> anyhow::Result<Option<AdminTurnDetail>> {
        let Ok(turn_uuid) = Uuid::parse_str(turn_id) else {
            return Ok(None);
        };
        let pool = &self.pool;
        let tenant_id = &self.tenant_id;
        let agent = &self.agent;

        let res = retrying("load turn", || async {
            let row = sqlx::query(
                "SELECT turn_id, session_id, channel, user_id, model, started_at, duration_ms, \
                 stop, steps, error_kind, compactions, input_tokens, output_tokens, \
                 cache_read_tokens, cache_write_tokens, reasoning_tokens \
                 FROM agent_rt.agent_turn \
                 WHERE tenant_id = $1 AND agent = $2 AND turn_id = $3",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(turn_uuid)
            .fetch_optional(pool)
            .await?;

            let Some(r) = row else {
                return Ok(None);
            };

            let ev_rows = sqlx::query(
                "SELECT kind, step, name, duration_ms, is_error, detail \
                 FROM agent_rt.agent_turn_event WHERE turn_id = $1 ORDER BY seq",
            )
            .bind(turn_uuid)
            .fetch_all(pool)
            .await?;

            Ok(Some((r, ev_rows)))
        })
        .await?;

        let Some((r, ev_rows)) = res else {
            return Ok(None);
        };

        let mut events = Vec::with_capacity(ev_rows.len());
        for e in ev_rows {
            events.push(AdminTraceEventRow {
                kind: e.try_get("kind")?,
                step: e.try_get("step")?,
                name: e.try_get("name")?,
                duration_ms: e.try_get("duration_ms")?,
                is_error: e.try_get("is_error")?,
                detail: e.try_get("detail")?,
            });
        }

        let tid: Uuid = r.try_get("turn_id")?;
        Ok(Some(AdminTurnDetail {
            turn_id: tid.to_string(),
            session_id: r.try_get("session_id")?,
            channel: r.try_get("channel")?,
            user_id: r.try_get("user_id")?,
            model: r.try_get("model")?,
            started_at: r.try_get("started_at")?,
            duration_ms: r.try_get("duration_ms")?,
            stop: r.try_get("stop")?,
            steps: r.try_get("steps")?,
            error_kind: r.try_get("error_kind")?,
            input_tokens: r.try_get("input_tokens")?,
            output_tokens: r.try_get("output_tokens")?,
            compactions: r.try_get("compactions")?,
            cache_read_tokens: r.try_get("cache_read_tokens")?,
            cache_write_tokens: r.try_get("cache_write_tokens")?,
            reasoning_tokens: r.try_get("reasoning_tokens")?,
            events,
        }))
    }

    pub async fn usage(&self, days: i32) -> anyhow::Result<AdminUsageReport> {
        let clamped = days.clamp(1, MAX_DAYS);
        let back = clamped - 1;
        let pool = &self.pool;
        let tenant_id = &self.tenant_id;
        let agent = &self.agent;
        let tz = &self.timezone;

        let (today, rows, all_time) = retrying("load usage", || async {
            let today_row = sqlx::query("SELECT CAST((now() AT TIME ZONE $1) AS date) AS today")
                .bind(tz)
                .fetch_one(pool)
                .await?;
            let today: NaiveDate = today_row.try_get("today")?;

            let usage_rows = sqlx::query(
                "SELECT CAST((started_at AT TIME ZONE $3) AS date) AS day, \
                 COUNT(*)::bigint AS turns, \
                 COUNT(*) FILTER (WHERE stop <> 'completed')::bigint AS failed, \
                 COALESCE(SUM(input_tokens::bigint), 0)::bigint AS input_tokens, \
                 COALESCE(SUM(output_tokens::bigint), 0)::bigint AS output_tokens \
                 FROM agent_rt.agent_turn \
                 WHERE tenant_id = $1 AND agent = $2 \
                 AND started_at >= CAST(CAST((now() AT TIME ZONE $3) AS date) - $4::integer AS timestamp) AT TIME ZONE $3 \
                 GROUP BY 1 ORDER BY 1",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(tz)
            .bind(back)
            .fetch_all(pool)
            .await?;

            let all_row = sqlx::query(
                "SELECT \
                 COUNT(*)::bigint AS turns, \
                 COUNT(*) FILTER (WHERE stop <> 'completed')::bigint AS failed, \
                 COALESCE(SUM(input_tokens::bigint), 0)::bigint AS input_tokens, \
                 COALESCE(SUM(output_tokens::bigint), 0)::bigint AS output_tokens \
                 FROM agent_rt.agent_turn \
                 WHERE tenant_id = $1 AND agent = $2",
            )
            .bind(tenant_id)
            .bind(agent)
            .fetch_one(pool)
            .await?;

            let all_time = AdminUsageTotals {
                turns: all_row.try_get("turns")?,
                failed: all_row.try_get("failed")?,
                input_tokens: all_row.try_get("input_tokens")?,
                output_tokens: all_row.try_get("output_tokens")?,
            };

            Ok((today, usage_rows, all_time))
        })
        .await?;

        let mut by_day: HashMap<NaiveDate, (i64, i64, i64, i64)> = HashMap::with_capacity(rows.len());
        for r in rows {
            let day: NaiveDate = r.try_get("day")?;
            let turns: i64 = r.try_get("turns")?;
            let failed: i64 = r.try_get("failed")?;
            let input_tokens: i64 = r.try_get("input_tokens")?;
            let output_tokens: i64 = r.try_get("output_tokens")?;
            by_day.insert(day, (turns, failed, input_tokens, output_tokens));
        }

        let mut out = Vec::with_capacity(clamped as usize);
        for offset in (0..clamped).rev() {
            let day = today - chrono::Duration::days(offset as i64);
            let (turns, failed, input_tokens, output_tokens) =
                by_day.get(&day).copied().unwrap_or((0, 0, 0, 0));
            out.push(AdminUsageDay {
                day: day.format("%Y-%m-%d").to_string(),
                turns,
                failed,
                input_tokens,
                output_tokens,
            });
        }

        Ok(AdminUsageReport {
            today: Some(today.format("%Y-%m-%d").to_string()),
            days: out,
            all_time,
        })
    }
}
