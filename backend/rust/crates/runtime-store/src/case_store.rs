//! PostgreSQL case store (`cases/store.py` port) on `agent_rt.agent_case` and
//! `agent_rt.agent_case_event`.

use agent_proto::{CaseRecord, CaseStatus, WaitFor};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};

use crate::db::{retrying, sanitize_json_nul};

pub const MAX_DETAIL_CHARS: usize = 1900;
pub const LIST_LIMIT: i64 = 100;

const CASE_COLUMNS: &str = "id, tenant_id, agent, plugin, kind, key, channel, conversation_id, \
    user_id, session_id, goal, status, node, state, wait_for, wake_at, deadline, turns, \
    proactive_sent, end_reason, version, created_at, updated_at, closed_at, pending";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaseEventRow {
    pub seq: i32,
    pub at: DateTime<Utc>,
    pub kind: String,
    pub node: Option<String>,
    pub detail: Value,
}

#[derive(Debug, Clone)]
pub struct PostgresCaseStore {
    pool: PgPool,
    tenant_id: String,
    agent: String,
}

impl PostgresCaseStore {
    pub fn new(pool: PgPool, tenant_id: impl Into<String>, agent: impl Into<String>) -> Self {
        Self {
            pool,
            tenant_id: tenant_id.into(),
            agent: agent.into(),
        }
    }

    pub async fn open(
        &self,
        plugin: &str,
        record: &CaseRecord,
    ) -> anyhow::Result<(CaseRecord, bool)> {
        let state_val = sanitize_json_nul(record.state.clone());
        let deadline = record
            .deadline
            .unwrap_or_else(|| record.created_at + chrono::Duration::days(14));
        let open_sql = format!(
            "INSERT INTO agent_rt.agent_case \
             (tenant_id, agent, plugin, kind, key, channel, conversation_id, user_id, session_id, \
              goal, status, node, state, deadline, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16) \
             ON CONFLICT (tenant_id, agent, plugin, kind, key) \
             WHERE status IN ('open', 'waiting', 'needs_human') \
             DO NOTHING RETURNING {CASE_COLUMNS}"
        );
        let pool = &self.pool;
        let tenant_id = &self.tenant_id;
        let agent = &self.agent;
        let status_str = record.status.as_str();

        let created = retrying("open a case", || async {
            sqlx::query(&open_sql)
                .bind(tenant_id)
                .bind(agent)
                .bind(plugin)
                .bind(&record.kind)
                .bind(&record.key)
                .bind(&record.channel)
                .bind(&record.conversation_id)
                .bind(&record.user_id)
                .bind(&record.session_id)
                .bind(&record.goal)
                .bind(status_str)
                .bind(&record.node)
                .bind(&state_val)
                .bind(deadline)
                .bind(record.created_at)
                .bind(record.updated_at)
                .fetch_optional(pool)
                .await
        })
        .await?;

        if let Some(row) = created {
            return Ok((row_to_case(row)?, true));
        }
        if let Some(existing) = self.live(&record.kind, &record.key).await? {
            return Ok((existing, false));
        }
        // Race: closed between insert and read — retry once.
        let retry_row = sqlx::query(&open_sql)
            .bind(tenant_id)
            .bind(agent)
            .bind(plugin)
            .bind(&record.kind)
            .bind(&record.key)
            .bind(&record.channel)
            .bind(&record.conversation_id)
            .bind(&record.user_id)
            .bind(&record.session_id)
            .bind(&record.goal)
            .bind(status_str)
            .bind(&record.node)
            .bind(&state_val)
            .bind(deadline)
            .bind(record.created_at)
            .bind(record.updated_at)
            .fetch_one(pool)
            .await?;
        Ok((row_to_case(retry_row)?, true))
    }

    pub async fn get(&self, case_id: i64) -> anyhow::Result<Option<CaseRecord>> {
        let sql = format!(
            "SELECT {CASE_COLUMNS} FROM agent_rt.agent_case \
             WHERE tenant_id = $1 AND agent = $2 AND id = $3"
        );
        let pool = &self.pool;
        let tenant_id = &self.tenant_id;
        let agent = &self.agent;
        let row = retrying("load a case", || async {
            sqlx::query(&sql)
                .bind(tenant_id)
                .bind(agent)
                .bind(case_id)
                .fetch_optional(pool)
                .await
        })
        .await?;
        row.map(row_to_case).transpose()
    }

    pub async fn live(&self, kind: &str, key: &str) -> anyhow::Result<Option<CaseRecord>> {
        let sql = format!(
            "SELECT {CASE_COLUMNS} FROM agent_rt.agent_case \
             WHERE tenant_id = $1 AND agent = $2 AND kind = $3 AND key = $4 \
             AND status IN ('open', 'waiting', 'needs_human')"
        );
        let pool = &self.pool;
        let tenant_id = &self.tenant_id;
        let agent = &self.agent;
        let row = retrying("find a live case", || async {
            sqlx::query(&sql)
                .bind(tenant_id)
                .bind(agent)
                .bind(kind)
                .bind(key)
                .fetch_optional(pool)
                .await
        })
        .await?;
        row.map(row_to_case).transpose()
    }

    pub async fn waiting_in_chat(
        &self,
        channel: &str,
        conversation_id: &str,
    ) -> anyhow::Result<Vec<CaseRecord>> {
        let sql = format!(
            "SELECT {CASE_COLUMNS} FROM agent_rt.agent_case \
             WHERE tenant_id = $1 AND agent = $2 AND channel = $3 AND conversation_id = $4 \
             AND status = 'waiting'"
        );
        let pool = &self.pool;
        let tenant_id = &self.tenant_id;
        let agent = &self.agent;
        let rows = retrying("find cases of a chat", || async {
            sqlx::query(&sql)
                .bind(tenant_id)
                .bind(agent)
                .bind(channel)
                .bind(conversation_id)
                .fetch_all(pool)
                .await
        })
        .await?;
        rows.into_iter().map(row_to_case).collect()
    }

    pub async fn due(&self, now: DateTime<Utc>, limit: i64) -> anyhow::Result<Vec<CaseRecord>> {
        let sql = format!(
            "SELECT {CASE_COLUMNS} FROM agent_rt.agent_case \
             WHERE tenant_id = $1 AND agent = $2 \
             AND (status = 'open' OR (status = 'waiting' AND wake_at <= $3)) \
             ORDER BY COALESCE(wake_at, updated_at) LIMIT $4"
        );
        let pool = &self.pool;
        let tenant_id = &self.tenant_id;
        let agent = &self.agent;
        let rows = retrying("find due cases", || async {
            sqlx::query(&sql)
                .bind(tenant_id)
                .bind(agent)
                .bind(now)
                .bind(limit)
                .fetch_all(pool)
                .await
        })
        .await?;
        rows.into_iter().map(row_to_case).collect()
    }

    pub async fn save(&self, record: &CaseRecord) -> anyhow::Result<Option<CaseRecord>> {
        let state_val = sanitize_json_nul(record.state.clone());
        let status_str = record.status.as_str();
        let wait_for = record.wait_for.map(|w| w.as_str());
        let pool = &self.pool;
        let tenant_id = &self.tenant_id;
        let agent = &self.agent;

        let row = retrying("save a case", || async {
            sqlx::query(
                "UPDATE agent_rt.agent_case \
                 SET goal = $4, status = $5, node = $6, state = $7, wait_for = $8, wake_at = $9, \
                 turns = $10, proactive_sent = $11, end_reason = $12, closed_at = $13, \
                 updated_at = $14, version = version + 1 \
                 WHERE tenant_id = $1 AND agent = $2 AND id = $3 AND version = $15 \
                 RETURNING version",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(record.id)
            .bind(&record.goal)
            .bind(status_str)
            .bind(&record.node)
            .bind(&state_val)
            .bind(wait_for)
            .bind(record.wake_at)
            .bind(record.turns)
            .bind(record.proactive_sent)
            .bind(&record.end_reason)
            .bind(record.closed_at)
            .bind(record.updated_at)
            .bind(record.version)
            .fetch_optional(pool)
            .await
        })
        .await?;

        match row {
            None => Ok(None),
            Some(r) => {
                let mut saved = record.clone();
                saved.version = r.try_get("version")?;
                Ok(Some(saved))
            }
        }
    }

    pub async fn log(
        &self,
        case_id: i64,
        kind: &str,
        node: Option<&str>,
        detail: &Value,
        at: DateTime<Utc>,
    ) -> anyhow::Result<()> {
        let bounded = bound_detail(detail);
        let pool = &self.pool;
        retrying("log a case event", || async {
            sqlx::query(
                "INSERT INTO agent_rt.agent_case_event (case_id, seq, at, kind, node, detail) \
                 SELECT $1, COALESCE(MAX(seq), 0) + 1, $2, $3, $4, $5 \
                 FROM agent_rt.agent_case_event WHERE case_id = $1",
            )
            .bind(case_id)
            .bind(at)
            .bind(kind)
            .bind(node)
            .bind(&bounded)
            .execute(pool)
            .await
        })
        .await?;
        Ok(())
    }

    pub async fn sent_since(
        &self,
        channel: &str,
        user_id: &str,
        since: DateTime<Utc>,
    ) -> anyhow::Result<i64> {
        let pool = &self.pool;
        let tenant_id = &self.tenant_id;
        let agent = &self.agent;
        let row = retrying("count messages sent to a person", || async {
            sqlx::query(
                "SELECT COUNT(*)::bigint AS cnt \
                 FROM agent_rt.agent_case_event e \
                 JOIN agent_rt.agent_case c ON c.id = e.case_id \
                 WHERE c.tenant_id = $1 AND c.agent = $2 AND c.channel = $3 \
                 AND c.user_id = $4 AND e.kind = 'sent' AND e.at >= $5",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(channel)
            .bind(user_id)
            .bind(since)
            .fetch_one(pool)
            .await
        })
        .await?;
        Ok(row.try_get("cnt")?)
    }

    pub async fn set_pending(
        &self,
        case_id: i64,
        turn: i32,
        channel: &str,
        conversation_id: &str,
        decision: &Value,
    ) -> anyhow::Result<bool> {
        let pending = sanitize_json_nul(json!({ "turn": turn, "decision": decision }));
        let pool = &self.pool;
        let tenant_id = &self.tenant_id;
        let agent = &self.agent;
        let row = retrying("keep a case's decision", || async {
            sqlx::query(
                "UPDATE agent_rt.agent_case SET pending = $7 \
                 WHERE tenant_id = $1 AND agent = $2 AND id = $3 AND turns = $4 \
                 AND channel = $5 AND conversation_id = $6 \
                 AND status IN ('open', 'waiting', 'needs_human') RETURNING id",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(case_id)
            .bind(turn)
            .bind(channel)
            .bind(conversation_id)
            .bind(&pending)
            .fetch_optional(pool)
            .await
        })
        .await?;
        Ok(row.is_some())
    }

    pub async fn pending(&self, case_id: i64, turn: i32) -> anyhow::Result<Option<Value>> {
        let pool = &self.pool;
        let tenant_id = &self.tenant_id;
        let agent = &self.agent;
        let row = retrying("read a case's decision", || async {
            sqlx::query(
                "SELECT pending FROM agent_rt.agent_case \
                 WHERE tenant_id = $1 AND agent = $2 AND id = $3",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(case_id)
            .fetch_optional(pool)
            .await
        })
        .await?;

        let Some(r) = row else {
            return Ok(None);
        };
        let pending: Option<Value> = r.try_get("pending")?;
        let Some(Value::Object(obj)) = pending else {
            return Ok(None);
        };
        if obj.get("turn").and_then(Value::as_i64) != Some(turn as i64) {
            return Ok(None);
        }
        match obj.get("decision") {
            Some(d) if d.is_object() => Ok(Some(d.clone())),
            _ => Ok(None),
        }
    }

    pub async fn list(
        &self,
        status: Option<&str>,
        limit: i64,
    ) -> anyhow::Result<Vec<CaseRecord>> {
        let sql = format!(
            "SELECT {CASE_COLUMNS} FROM agent_rt.agent_case \
             WHERE tenant_id = $1 AND agent = $2 \
             AND ($3::text IS NULL OR status = $3) \
             ORDER BY updated_at DESC LIMIT $4"
        );
        let pool = &self.pool;
        let tenant_id = &self.tenant_id;
        let agent = &self.agent;
        let rows = retrying("list cases", || async {
            sqlx::query(&sql)
                .bind(tenant_id)
                .bind(agent)
                .bind(status)
                .bind(limit)
                .fetch_all(pool)
                .await
        })
        .await?;
        rows.into_iter().map(row_to_case).collect()
    }

    pub async fn events(&self, case_id: i64, limit: i64) -> anyhow::Result<Vec<CaseEventRow>> {
        let pool = &self.pool;
        let tenant_id = &self.tenant_id;
        let agent = &self.agent;
        let rows = retrying("read a case's log", || async {
            sqlx::query(
                "SELECT e.seq, e.at, e.kind, e.node, e.detail \
                 FROM agent_rt.agent_case_event e \
                 JOIN agent_rt.agent_case c ON c.id = e.case_id \
                 WHERE c.tenant_id = $1 AND c.agent = $2 AND e.case_id = $3 \
                 ORDER BY e.seq DESC LIMIT $4",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(case_id)
            .bind(limit)
            .fetch_all(pool)
            .await
        })
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for r in rows.into_iter().rev() {
            out.push(CaseEventRow {
                seq: r.try_get("seq")?,
                at: r.try_get("at")?,
                kind: r.try_get("kind")?,
                node: r.try_get("node")?,
                detail: r.try_get("detail")?,
            });
        }
        Ok(out)
    }
}

fn bound_detail(detail: &Value) -> Value {
    let clean = sanitize_json_nul(detail.clone());
    let serialized = serde_json::to_string(&clean).unwrap_or_else(|_| "{}".to_string());
    if serialized.chars().count() <= MAX_DETAIL_CHARS {
        return if clean.is_object() {
            clean
        } else {
            json!({ "value": clean })
        };
    }
    let clipped: String = serialized.chars().take(MAX_DETAIL_CHARS).collect();
    json!({ "cut": clipped })
}

fn parse_case_status(s: &str) -> CaseStatus {
    match s {
        "open" => CaseStatus::Open,
        "waiting" => CaseStatus::Waiting,
        "needs_human" => CaseStatus::NeedsHuman,
        "done" => CaseStatus::Done,
        _ => CaseStatus::Stopped,
    }
}

fn parse_wait_for(s: &str) -> Option<WaitFor> {
    match s {
        "customer" => Some(WaitFor::Customer),
        "clock" => Some(WaitFor::Clock),
        "event" => Some(WaitFor::Event),
        _ => None,
    }
}

fn row_to_case(r: sqlx::postgres::PgRow) -> anyhow::Result<CaseRecord> {
    let status_str: String = r.try_get("status")?;
    let wait_str: Option<String> = r.try_get("wait_for")?;
    Ok(CaseRecord {
        id: r.try_get("id")?,
        tenant_id: r.try_get("tenant_id")?,
        agent: r.try_get("agent")?,
        plugin: r.try_get("plugin")?,
        kind: r.try_get("kind")?,
        key: r.try_get("key")?,
        channel: r.try_get("channel")?,
        conversation_id: r.try_get("conversation_id")?,
        user_id: r.try_get("user_id")?,
        session_id: r.try_get("session_id")?,
        goal: r.try_get("goal")?,
        status: parse_case_status(&status_str),
        node: r.try_get("node")?,
        state: r.try_get("state")?,
        wait_for: wait_str.as_deref().and_then(parse_wait_for),
        wake_at: r.try_get("wake_at")?,
        deadline: r.try_get("deadline")?,
        turns: r.try_get("turns")?,
        proactive_sent: r.try_get("proactive_sent")?,
        end_reason: r.try_get("end_reason")?,
        version: r.try_get("version")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
        closed_at: r.try_get("closed_at")?,
        pending: r.try_get("pending")?,
    })
}
