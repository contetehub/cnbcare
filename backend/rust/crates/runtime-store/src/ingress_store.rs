//! Durable inbound queue, conversation epochs, and advisory per-session run locks
//! (`ingress_store.py` port) on `agent_rt.agent_ingress` & `agent_rt.agent_conversation`.

use std::time::{Duration, Instant};

use agent_proto::{InboundMessage, IngressRow, IngressStorePort};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::pool::PoolConnection;
use sqlx::{PgPool, Postgres, Row};
use thiserror::Error;

use crate::db::{retrying, sanitize_json_nul};

pub const MAX_DELIVERY_ERROR: usize = 1000;
pub const DEFAULT_STALE_DELIVERY_S: f64 = 120.0;
pub const DEFAULT_DELIVERY_LIMIT: i64 = 50;
pub const LOCK_POLL_MS: u64 = 200;

const INGRESS_COLUMNS: &str = "id, tenant_id, agent, channel, external_id, conversation_id, \
    user_id, session_id, text, metadata, status, attempts, error_kind, reply, received_at, \
    started_at, finished_at, delivery, delivery_attempts, delivered_parts, delivery_error, \
    delivery_at, delivery_after";

#[derive(Debug, Error)]
#[error("session {session_id} is busy")]
pub struct SessionBusyError {
    pub session_id: String,
}

/// PostgreSQL implementation of `agent_proto::IngressStorePort` over
/// `agent_rt.agent_ingress` and `agent_rt.agent_conversation`.
#[derive(Debug, Clone)]
pub struct PostgresIngressStore {
    pool: PgPool,
    stale_delivery_s: f64,
    delivery_limit: i64,
}

impl PostgresIngressStore {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            stale_delivery_s: DEFAULT_STALE_DELIVERY_S,
            delivery_limit: DEFAULT_DELIVERY_LIMIT,
        }
    }

    pub fn with_stale_delivery_s(mut self, stale_s: f64) -> Self {
        self.stale_delivery_s = stale_s;
        self
    }

    pub fn with_delivery_limit(mut self, limit: i64) -> Self {
        self.delivery_limit = limit;
        self
    }

    /// Inserts an inbound message or returns the existing duplicate `(row, created)`.
    pub async fn accept(
        &self,
        tenant_id: &str,
        agent: &str,
        session_id: &str,
        msg: &InboundMessage,
        deliver: bool,
    ) -> anyhow::Result<(IngressRow, bool)> {
        let metadata = sanitize_json_nul(serde_json::to_value(&msg.metadata)?);
        let text = msg.text.replace('\0', "");
        let external_id = msg.message_id.replace('\0', "");
        let conversation_id = msg.conversation_id.replace('\0', "");
        let user_id = msg.user_id.replace('\0', "");
        let delivery = if deliver { Some("pending") } else { None };
        let pool = &self.pool;

        let insert_sql = format!(
            "INSERT INTO agent_rt.agent_ingress \
             (tenant_id, agent, channel, external_id, conversation_id, user_id, session_id, text, metadata, delivery) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
             ON CONFLICT DO NOTHING RETURNING {INGRESS_COLUMNS}"
        );
        let find_sql = format!(
            "SELECT {INGRESS_COLUMNS} FROM agent_rt.agent_ingress \
             WHERE tenant_id = $1 AND agent = $2 AND channel = $3 AND external_id = $4"
        );

        let (row, created) = retrying("accept message", || async {
            let mut tx = pool.begin().await?;
            let inserted = sqlx::query(&insert_sql)
                .bind(tenant_id)
                .bind(agent)
                .bind(&msg.channel)
                .bind(&external_id)
                .bind(&conversation_id)
                .bind(&user_id)
                .bind(session_id)
                .bind(&text)
                .bind(&metadata)
                .bind(delivery)
                .fetch_optional(&mut *tx)
                .await?;

            if let Some(r) = inserted {
                tx.commit().await?;
                return Ok((r, true));
            }

            let existing = sqlx::query(&find_sql)
                .bind(tenant_id)
                .bind(agent)
                .bind(&msg.channel)
                .bind(&external_id)
                .fetch_one(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok((existing, false))
        })
        .await?;

        Ok((row_to_ingress(row)?, created))
    }

    pub async fn next_queued(
        &self,
        tenant_id: &str,
        agent: &str,
        session_id: &str,
    ) -> anyhow::Result<Option<IngressRow>> {
        let sql = format!(
            "SELECT {INGRESS_COLUMNS} FROM agent_rt.agent_ingress \
             WHERE tenant_id = $1 AND session_id = $2 AND agent = $3 AND status = 'queued' \
             ORDER BY id LIMIT 1"
        );
        let pool = &self.pool;
        let row = retrying("next message", || async {
            sqlx::query(&sql)
                .bind(tenant_id)
                .bind(session_id)
                .bind(agent)
                .fetch_optional(pool)
                .await
        })
        .await?;
        row.map(row_to_ingress).transpose()
    }

    pub async fn queued_in_session(
        &self,
        tenant_id: &str,
        agent: &str,
        session_id: &str,
        limit: i64,
    ) -> anyhow::Result<Vec<IngressRow>> {
        let sql = format!(
            "SELECT {INGRESS_COLUMNS} FROM agent_rt.agent_ingress \
             WHERE tenant_id = $1 AND session_id = $2 AND agent = $3 AND status = 'queued' \
             ORDER BY id LIMIT $4"
        );
        let pool = &self.pool;
        let rows = retrying("list queued messages", || async {
            sqlx::query(&sql)
                .bind(tenant_id)
                .bind(session_id)
                .bind(agent)
                .bind(limit)
                .fetch_all(pool)
                .await
        })
        .await?;
        rows.into_iter().map(row_to_ingress).collect()
    }

    pub async fn claim(&self, id: i64) -> anyhow::Result<Option<IngressRow>> {
        let sql = format!(
            "UPDATE agent_rt.agent_ingress \
             SET status = 'processing', attempts = attempts + 1, started_at = now() \
             WHERE id = $1 AND status = 'queued' RETURNING {INGRESS_COLUMNS}"
        );
        let pool = &self.pool;
        let row = retrying("claim message", || async {
            sqlx::query(&sql).bind(id).fetch_optional(pool).await
        })
        .await?;
        row.map(row_to_ingress).transpose()
    }

    pub async fn processing(&self, agent: &str) -> anyhow::Result<Vec<IngressRow>> {
        let sql = format!(
            "SELECT {INGRESS_COLUMNS} FROM agent_rt.agent_ingress \
             WHERE agent = $1 AND status = 'processing' ORDER BY id"
        );
        let pool = &self.pool;
        let rows = retrying("list processing", || async {
            sqlx::query(&sql).bind(agent).fetch_all(pool).await
        })
        .await?;
        rows.into_iter().map(row_to_ingress).collect()
    }

    pub async fn requeue(&self, id: i64, max_attempts: i32) -> anyhow::Result<Option<String>> {
        let pool = &self.pool;
        let row = retrying("requeue message", || async {
            sqlx::query(
                "UPDATE agent_rt.agent_ingress SET \
                 status = CASE WHEN attempts >= $2 THEN 'dead' ELSE 'queued' END, \
                 error_kind = CASE WHEN attempts >= $2 THEN 'interrupted' ELSE NULL END, \
                 finished_at = CASE WHEN attempts >= $2 THEN now() ELSE NULL END \
                 WHERE id = $1 AND status = 'processing' RETURNING status",
            )
            .bind(id)
            .bind(max_attempts)
            .fetch_optional(pool)
            .await
        })
        .await?;
        match row {
            None => Ok(None),
            Some(r) => Ok(Some(r.try_get("status")?)),
        }
    }

    pub async fn queued_sessions(&self, agent: &str) -> anyhow::Result<Vec<(String, String)>> {
        let pool = &self.pool;
        let rows = retrying("list queued sessions", || async {
            sqlx::query(
                "SELECT DISTINCT tenant_id, session_id FROM agent_rt.agent_ingress \
                 WHERE agent = $1 AND status = 'queued' ORDER BY tenant_id, session_id",
            )
            .bind(agent)
            .fetch_all(pool)
            .await
        })
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push((r.try_get("tenant_id")?, r.try_get("session_id")?));
        }
        Ok(out)
    }

    pub async fn due_deliveries(
        &self,
        tenant_id: &str,
        agent: &str,
        channels: &[String],
        stale_s: f64,
        limit: i64,
    ) -> anyhow::Result<Vec<IngressRow>> {
        if channels.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT {cols} FROM agent_rt.agent_ingress AS i \
             WHERE i.tenant_id = $1 AND i.agent = $2 AND i.channel = ANY($3) \
             AND i.status IN ('done', 'failed', 'dead') \
             AND ((i.delivery = 'pending' AND (i.delivery_after IS NULL OR i.delivery_after <= now())) \
                  OR (i.delivery = 'sending' AND i.delivery_at < now() - make_interval(secs => $4))) \
             AND NOT EXISTS ( \
                 SELECT 1 FROM agent_rt.agent_ingress e \
                 WHERE e.agent = i.agent AND e.tenant_id = i.tenant_id \
                 AND e.session_id = i.session_id AND e.id < i.id \
                 AND e.delivery IN ('pending', 'sending') \
             ) ORDER BY i.id LIMIT $5",
            cols = prefixed_ingress_columns("i")
        );
        let pool = &self.pool;
        let rows = retrying("list due deliveries", || async {
            sqlx::query(&sql)
                .bind(tenant_id)
                .bind(agent)
                .bind(channels)
                .bind(stale_s)
                .bind(limit)
                .fetch_all(pool)
                .await
        })
        .await?;
        rows.into_iter().map(row_to_ingress).collect()
    }

    pub async fn claim_delivery(
        &self,
        tenant_id: &str,
        agent: &str,
        id: i64,
        stale_s: f64,
    ) -> anyhow::Result<Option<IngressRow>> {
        let sql = format!(
            "UPDATE agent_rt.agent_ingress AS i \
             SET delivery = 'sending', delivery_attempts = i.delivery_attempts + 1, delivery_at = now() \
             WHERE i.tenant_id = $1 AND i.agent = $2 AND i.id = $3 \
             AND i.status IN ('done', 'failed', 'dead') \
             AND ((i.delivery = 'pending' AND (i.delivery_after IS NULL OR i.delivery_after <= now())) \
                  OR (i.delivery = 'sending' AND i.delivery_at < now() - make_interval(secs => $4))) \
             AND NOT EXISTS ( \
                 SELECT 1 FROM agent_rt.agent_ingress e \
                 WHERE e.agent = i.agent AND e.tenant_id = i.tenant_id \
                 AND e.session_id = i.session_id AND e.id < i.id \
                 AND e.delivery IN ('pending', 'sending') \
             ) RETURNING {cols}",
            cols = prefixed_ingress_columns("i")
        );
        let pool = &self.pool;
        let row = retrying("claim delivery", || async {
            sqlx::query(&sql)
                .bind(tenant_id)
                .bind(agent)
                .bind(id)
                .bind(stale_s)
                .fetch_optional(pool)
                .await
        })
        .await?;
        row.map(row_to_ingress).transpose()
    }

    pub async fn delivery_progress(&self, id: i64, parts: i32) -> anyhow::Result<()> {
        let pool = &self.pool;
        retrying("delivery progress", || async {
            sqlx::query(
                "UPDATE agent_rt.agent_ingress SET delivered_parts = $2, delivery_at = now() WHERE id = $1",
            )
            .bind(id)
            .bind(parts)
            .execute(pool)
            .await
        })
        .await?;
        Ok(())
    }

    pub async fn retry_delivery(&self, id: i64, error: &str, after_s: f64) -> anyhow::Result<()> {
        let clipped = clip_error(error);
        let pool = &self.pool;
        retrying("retry delivery", || async {
            sqlx::query(
                "UPDATE agent_rt.agent_ingress \
                 SET delivery = 'pending', delivery_error = $2, delivery_after = now() + make_interval(secs => $3) \
                 WHERE id = $1",
            )
            .bind(id)
            .bind(&clipped)
            .bind(after_s)
            .execute(pool)
            .await
        })
        .await?;
        Ok(())
    }

    pub async fn finish_delivery(
        &self,
        id: i64,
        outcome: &str,
        error: Option<&str>,
    ) -> anyhow::Result<()> {
        let clipped = error.map(clip_error);
        let pool = &self.pool;
        retrying("finish delivery", || async {
            sqlx::query(
                "UPDATE agent_rt.agent_ingress \
                 SET delivery = $2, delivery_error = $3, delivery_after = NULL, delivery_at = now() \
                 WHERE id = $1",
            )
            .bind(id)
            .bind(outcome)
            .bind(clipped.as_deref())
            .execute(pool)
            .await
        })
        .await?;
        Ok(())
    }
}

#[async_trait]
impl IngressStorePort for PostgresIngressStore {
    async fn current_epoch(
        &self,
        tenant_id: &str,
        agent: &str,
        channel: &str,
        conversation_id: &str,
    ) -> anyhow::Result<i32> {
        let pool = &self.pool;
        let row = retrying("conversation epoch", || async {
            sqlx::query(
                "SELECT epoch FROM agent_rt.agent_conversation \
                 WHERE tenant_id = $1 AND agent = $2 AND channel = $3 AND conversation_id = $4",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(channel)
            .bind(conversation_id)
            .fetch_optional(pool)
            .await
        })
        .await?;
        match row {
            None => Ok(0),
            Some(r) => Ok(r.try_get("epoch")?),
        }
    }

    async fn reset_conversation(
        &self,
        tenant_id: &str,
        agent: &str,
        channel: &str,
        conversation_id: &str,
    ) -> anyhow::Result<i32> {
        let pool = &self.pool;
        let row = retrying("reset conversation", || async {
            sqlx::query(
                "INSERT INTO agent_rt.agent_conversation (tenant_id, agent, channel, conversation_id, epoch) \
                 VALUES ($1, $2, $3, $4, 1) \
                 ON CONFLICT (tenant_id, agent, channel, conversation_id) DO UPDATE SET \
                 epoch = agent_rt.agent_conversation.epoch + 1, updated_at = now() \
                 RETURNING epoch",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(channel)
            .bind(conversation_id)
            .fetch_one(pool)
            .await
        })
        .await?;
        Ok(row.try_get("epoch")?)
    }

    async fn enqueue(
        &self,
        tenant_id: &str,
        agent: &str,
        session_id: &str,
        msg: &InboundMessage,
    ) -> anyhow::Result<Option<IngressRow>> {
        let metadata = sanitize_json_nul(serde_json::to_value(&msg.metadata)?);
        let text = msg.text.replace('\0', "");
        let external_id = msg.message_id.replace('\0', "");
        let conversation_id = msg.conversation_id.replace('\0', "");
        let user_id = msg.user_id.replace('\0', "");
        let sql = format!(
            "INSERT INTO agent_rt.agent_ingress \
             (tenant_id, agent, channel, external_id, conversation_id, user_id, session_id, text, metadata, delivery) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, NULL) \
             ON CONFLICT DO NOTHING RETURNING {INGRESS_COLUMNS}"
        );
        let pool = &self.pool;
        let row = retrying("enqueue message", || async {
            sqlx::query(&sql)
                .bind(tenant_id)
                .bind(agent)
                .bind(&msg.channel)
                .bind(&external_id)
                .bind(&conversation_id)
                .bind(&user_id)
                .bind(session_id)
                .bind(&text)
                .bind(&metadata)
                .fetch_optional(pool)
                .await
        })
        .await?;
        row.map(row_to_ingress).transpose()
    }

    async fn claim_pending(
        &self,
        tenant_id: &str,
        agent: &str,
        session_id: &str,
    ) -> anyhow::Result<Vec<IngressRow>> {
        let sql = format!(
            "WITH picked AS ( \
                SELECT id FROM agent_rt.agent_ingress \
                WHERE tenant_id = $1 AND agent = $2 AND session_id = $3 AND status = 'queued' \
                ORDER BY id FOR UPDATE SKIP LOCKED \
             ) \
             UPDATE agent_rt.agent_ingress AS i \
             SET status = 'processing', attempts = i.attempts + 1, started_at = now() \
             FROM picked WHERE i.id = picked.id \
             RETURNING {cols}",
            cols = prefixed_ingress_columns("i")
        );
        let pool = &self.pool;
        let rows = retrying("claim pending messages", || async {
            sqlx::query(&sql)
                .bind(tenant_id)
                .bind(agent)
                .bind(session_id)
                .fetch_all(pool)
                .await
        })
        .await?;
        let mut out: Vec<IngressRow> = rows
            .into_iter()
            .map(row_to_ingress)
            .collect::<anyhow::Result<_>>()?;
        out.sort_by_key(|r| r.id);
        Ok(out)
    }

    async fn mark_done(
        &self,
        ids: &[i64],
        reply: Option<&Value>,
        delivery: Option<&str>,
    ) -> anyhow::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        // `agent_ingress_reply_when_done` requires `reply IS NOT NULL` whenever `status = 'done'`.
        let safe_reply = sanitize_json_nul(reply.cloned().unwrap_or_else(|| json!({})));
        let pool = &self.pool;
        retrying("mark done", || async {
            sqlx::query(
                "UPDATE agent_rt.agent_ingress \
                 SET status = 'done', reply = $2, error_kind = NULL, finished_at = now(), \
                 delivery = COALESCE($3, delivery) \
                 WHERE id = ANY($1)",
            )
            .bind(ids)
            .bind(&safe_reply)
            .bind(delivery)
            .execute(pool)
            .await
        })
        .await?;
        Ok(())
    }

    async fn mark_failed(&self, ids: &[i64], error_kind: &str) -> anyhow::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let pool = &self.pool;
        retrying("mark failed", || async {
            sqlx::query(
                "UPDATE agent_rt.agent_ingress \
                 SET status = 'failed', error_kind = $2, finished_at = now() \
                 WHERE id = ANY($1)",
            )
            .bind(ids)
            .bind(error_kind)
            .execute(pool)
            .await
        })
        .await?;
        Ok(())
    }

    async fn pending_deliveries(
        &self,
        tenant_id: &str,
        agent: &str,
    ) -> anyhow::Result<Vec<IngressRow>> {
        let sql = format!(
            "SELECT {cols} FROM agent_rt.agent_ingress AS i \
             WHERE i.tenant_id = $1 AND i.agent = $2 \
             AND i.status IN ('done', 'failed', 'dead') \
             AND ((i.delivery = 'pending' AND (i.delivery_after IS NULL OR i.delivery_after <= now())) \
                  OR (i.delivery = 'sending' AND i.delivery_at < now() - make_interval(secs => $3))) \
             AND NOT EXISTS ( \
                 SELECT 1 FROM agent_rt.agent_ingress e \
                 WHERE e.agent = i.agent AND e.tenant_id = i.tenant_id \
                 AND e.session_id = i.session_id AND e.id < i.id \
                 AND e.delivery IN ('pending', 'sending') \
             ) ORDER BY i.id LIMIT $4",
            cols = prefixed_ingress_columns("i")
        );
        let pool = &self.pool;
        let stale_s = self.stale_delivery_s;
        let limit = self.delivery_limit;
        let rows = retrying("pending deliveries", || async {
            sqlx::query(&sql)
                .bind(tenant_id)
                .bind(agent)
                .bind(stale_s)
                .bind(limit)
                .fetch_all(pool)
                .await
        })
        .await?;
        rows.into_iter().map(row_to_ingress).collect()
    }

    async fn update_delivery(
        &self,
        id: i64,
        delivery: &str,
        attempts: i32,
        parts: i32,
        error: Option<&str>,
        next_after: Option<DateTime<Utc>>,
    ) -> anyhow::Result<()> {
        let clipped = error.map(clip_error);
        let pool = &self.pool;
        retrying("update delivery", || async {
            sqlx::query(
                "UPDATE agent_rt.agent_ingress \
                 SET delivery = $2, delivery_attempts = $3, delivered_parts = $4, \
                 delivery_error = $5, delivery_after = $6, delivery_at = now() \
                 WHERE id = $1",
            )
            .bind(id)
            .bind(delivery)
            .bind(attempts)
            .bind(parts)
            .bind(clipped.as_deref())
            .bind(next_after)
            .execute(pool)
            .await
        })
        .await?;
        Ok(())
    }

    async fn get(&self, id: i64) -> anyhow::Result<Option<IngressRow>> {
        let sql = format!("SELECT {INGRESS_COLUMNS} FROM agent_rt.agent_ingress WHERE id = $1");
        let pool = &self.pool;
        let row = retrying("get message", || async {
            sqlx::query(&sql).bind(id).fetch_optional(pool).await
        })
        .await?;
        row.map(row_to_ingress).transpose()
    }
}

fn prefixed_ingress_columns(alias: &str) -> String {
    INGRESS_COLUMNS
        .split(',')
        .map(|col| format!("{alias}.{}", col.trim()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn clip_error(error: &str) -> String {
    error.chars().take(MAX_DELIVERY_ERROR).collect()
}

fn row_to_ingress(r: sqlx::postgres::PgRow) -> anyhow::Result<IngressRow> {
    Ok(IngressRow {
        id: r.try_get("id")?,
        tenant_id: r.try_get("tenant_id")?,
        agent: r.try_get("agent")?,
        channel: r.try_get("channel")?,
        external_id: r.try_get("external_id")?,
        conversation_id: r.try_get("conversation_id")?,
        user_id: r.try_get("user_id")?,
        session_id: r.try_get("session_id")?,
        text: r.try_get("text")?,
        metadata: r.try_get("metadata")?,
        status: r.try_get("status")?,
        attempts: r.try_get("attempts")?,
        error_kind: r.try_get("error_kind")?,
        reply: r.try_get("reply")?,
        received_at: r.try_get("received_at")?,
        started_at: r.try_get("started_at")?,
        finished_at: r.try_get("finished_at")?,
        delivery: r.try_get("delivery")?,
        delivery_attempts: r.try_get("delivery_attempts")?,
        delivered_parts: r.try_get("delivered_parts")?,
        delivery_error: r.try_get("delivery_error")?,
        delivery_at: r.try_get("delivery_at")?,
        delivery_after: r.try_get("delivery_after")?,
    })
}

// ============================================================================
// PostgresSessionLocks (cross-process advisory lock per session)
// ============================================================================

/// Cross-process PostgreSQL advisory locks keyed by `agent-session:<tenant>:<session>`.
#[derive(Debug, Clone)]
pub struct PostgresSessionLocks {
    pool: PgPool,
}

pub struct SessionLockGuard {
    conn: Option<PoolConnection<Postgres>>,
    key: String,
}

impl SessionLockGuard {
    /// Explicitly releases the advisory lock and returns the connection to the pool.
    pub async fn release(mut self) -> anyhow::Result<()> {
        if let Some(mut conn) = self.conn.take() {
            sqlx::query("SELECT pg_advisory_unlock(hashtextextended($1, 0))")
                .bind(&self.key)
                .execute(&mut *conn)
                .await?;
        }
        Ok(())
    }
}

impl PostgresSessionLocks {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Acquires the session advisory lock, waiting up to `timeout` (`None` waits indefinitely,
    /// `Some(Duration::ZERO)` tries once). Call `guard.release().await` when finished.
    pub async fn acquire(
        &self,
        tenant_id: &str,
        session_id: &str,
        timeout: Option<Duration>,
    ) -> anyhow::Result<SessionLockGuard> {
        let key = format!("agent-session:{tenant_id}:{session_id}");
        let mut conn = self.pool.acquire().await?;
        let deadline = timeout.map(|t| Instant::now() + t);

        loop {
            let locked: bool =
                sqlx::query("SELECT pg_try_advisory_lock(hashtextextended($1, 0))")
                    .bind(&key)
                    .fetch_one(&mut *conn)
                    .await?
                    .get(0);
            if locked {
                return Ok(SessionLockGuard {
                    conn: Some(conn),
                    key,
                });
            }
            if let Some(end) = deadline {
                if Instant::now() >= end {
                    return Err(SessionBusyError {
                        session_id: session_id.to_string(),
                    }
                    .into());
                }
            }
            tokio::time::sleep(Duration::from_millis(LOCK_POLL_MS)).await;
        }
    }
}
