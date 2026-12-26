//! PostgreSQL store for conversations and messages (`agent_rt.cv_conversation`, `agent_rt.cv_message`).
//!
//! Uses runtime `sqlx::query(...)` exclusively (no compile-time `query!` macros).

use std::collections::HashMap;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::models::{
    origin_as_str, origin_from_db, ConvMessage, ConvRole, Conversation, NewMessage, Person,
};

#[async_trait]
pub trait ConversationStore: Send + Sync {
    /// Keeps the message (and its conversation, made when new); returns `false` when it was
    /// kept before or its conversation is excluded.
    async fn add(&self, message: &NewMessage) -> anyhow::Result<bool>;

    /// Newest first, and how many match; `query` is looked for in the title and the messages.
    async fn conversations(
        &self,
        channel: Option<&str>,
        query: &str,
        limit: i64,
        offset: i64,
    ) -> anyhow::Result<(Vec<Conversation>, i64)>;

    async fn get(&self, conversation_id: &str) -> anyhow::Result<Option<Conversation>>;

    /// The latest `limit` messages, oldest first.
    async fn messages(&self, conversation_id: &str, limit: i64) -> anyhow::Result<Vec<ConvMessage>>;

    async fn set_excluded(&self, conversation_id: &str, excluded: bool) -> anyhow::Result<bool>;

    async fn delete(&self, conversation_id: &str) -> anyhow::Result<bool>;

    /// Deletes these conversations with their messages; returns how many existed.
    async fn delete_many(&self, conversation_ids: &[String]) -> anyhow::Result<i64>;

    /// Deletes the messages older than `cutoff` and the non-excluded conversations left empty;
    /// returns how many messages were deleted.
    async fn purge_before(&self, cutoff: DateTime<Utc>) -> anyhow::Result<i64>;

    /// Everyone who wrote inbound messages in the channel (not the agent), most active first.
    async fn people(&self, channel: &str) -> anyhow::Result<Vec<Person>>;

    /// Gives these people's earlier inbound messages in the channel the role they now have;
    /// returns how many changed.
    async fn relabel(
        &self,
        channel: &str,
        sender_ids: &[String],
        role: ConvRole,
    ) -> anyhow::Result<i64>;

    /// Conversations with messages not yet looked at for episodes whose last message is not newer
    /// than `idle_before`, oldest first.
    async fn to_cut(
        &self,
        idle_before: DateTime<Utc>,
        limit: i64,
    ) -> anyhow::Result<Vec<Conversation>>;

    /// For each conversation, its messages not yet looked at for episodes, in seq order
    /// (at most `limit` in all).
    async fn uncut_messages(
        &self,
        conversation_ids: &[String],
        limit: i64,
    ) -> anyhow::Result<HashMap<String, Vec<ConvMessage>>>;

    /// Records the last message seq looked at for episodes per conversation.
    async fn mark_cut(&self, marks: &HashMap<String, i64>) -> anyhow::Result<()>;
}

const CONV_COLS: &str = "c.id, c.channel, c.external_id, c.is_group, c.title, c.excluded, \
     c.message_count, c.first_at, c.last_at";

/// For reads that never show tokens (the background cut): the same columns without the sum.
const NO_TOKEN_COLS: &str = "0::bigint AS turns, 0::bigint AS input_tokens, 0::bigint AS output_tokens";

const TOKEN_COLS: &str = "COALESCE(t.turns, 0)::bigint AS turns, \
     COALESCE(t.input_tokens, 0)::bigint AS input_tokens, \
     COALESCE(t.output_tokens, 0)::bigint AS output_tokens";

/// Sums the agent's turns over every session of the conversation. Session ids are
/// `<agent>:<channel>:<external_id>:<epoch>`, or `<agent>:<channel>:#<sha256(external_id)[..40]>:<epoch>`
/// when that is over 200 chars (`agent_proto::session_id_for`). `starts_with` is not a LIKE, so `%`/`_`
/// in an id stay literal. shortcut: agent_turn has no index for prefix search (only tenant_id first),
/// so each row costs a scan of the tenant's turns; add an index on (tenant_id, agent, session_id) if slow.
const TOKEN_JOIN: &str = "LEFT JOIN LATERAL ( \
         SELECT COUNT(*)::bigint AS turns, \
                COALESCE(SUM(x.input_tokens::bigint), 0)::bigint AS input_tokens, \
                COALESCE(SUM(x.output_tokens::bigint), 0)::bigint AS output_tokens \
         FROM agent_rt.agent_turn x \
         WHERE x.tenant_id = c.tenant_id AND x.agent = c.agent \
           AND (starts_with(x.session_id, c.agent || ':' || c.channel || ':' || c.external_id || ':') \
             OR starts_with(x.session_id, c.agent || ':' || c.channel || ':#' \
                  || left(encode(sha256(convert_to(c.external_id, 'UTF8')), 'hex'), 40) || ':')) \
     ) t ON TRUE";

pub fn like_pattern(query: &str) -> String {
    let escaped = query
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

#[derive(Clone)]
pub struct PostgresConversationStore {
    pool: PgPool,
    tenant_id: String,
    agent: String,
}

impl PostgresConversationStore {
    pub fn new(pool: PgPool, tenant_id: impl Into<String>, agent: impl Into<String>) -> Self {
        Self {
            pool,
            tenant_id: tenant_id.into(),
            agent: agent.into(),
        }
    }
}

#[async_trait]
impl ConversationStore for PostgresConversationStore {
    async fn add(&self, message: &NewMessage) -> anyhow::Result<bool> {
        let mut tx = self.pool.begin().await?;

        let excluded: bool = sqlx::query(
            "INSERT INTO agent_rt.cv_conversation \
             (tenant_id, agent, id, channel, external_id, is_group, title, first_at, last_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8) \
             ON CONFLICT (tenant_id, agent, id) DO UPDATE SET \
             title = CASE WHEN agent_rt.cv_conversation.title = '' THEN EXCLUDED.title \
             ELSE agent_rt.cv_conversation.title END \
             RETURNING excluded",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(&message.conversation_id)
        .bind(&message.channel)
        .bind(&message.external_id)
        .bind(message.is_group)
        .bind(&message.title_hint)
        .bind(message.at)
        .fetch_one(&mut *tx)
        .await?
        .try_get("excluded")?;

        if excluded {
            tx.commit().await?;
            return Ok(false);
        }

        let inserted = sqlx::query(
            "INSERT INTO agent_rt.cv_message \
             (tenant_id, agent, conversation_id, external_id, sender_id, sender_name, \
              role, origin, at, text, answered, meta) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) \
             ON CONFLICT (tenant_id, agent, conversation_id, external_id) DO NOTHING \
             RETURNING seq",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(&message.conversation_id)
        .bind(&message.message_id)
        .bind(&message.sender_id)
        .bind(&message.sender_name)
        .bind(message.role.as_str())
        .bind(origin_as_str(message.origin))
        .bind(message.at)
        .bind(&message.text)
        .bind(message.answered)
        .bind(&message.meta)
        .fetch_optional(&mut *tx)
        .await?;

        if inserted.is_none() {
            tx.commit().await?;
            return Ok(false);
        }

        sqlx::query(
            "UPDATE agent_rt.cv_conversation \
             SET message_count = message_count + 1, \
                 first_at = LEAST(first_at, $4), \
                 last_at = GREATEST(last_at, $4) \
             WHERE tenant_id = $1 AND agent = $2 AND id = $3",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(&message.conversation_id)
        .bind(message.at)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(true)
    }

    async fn conversations(
        &self,
        channel: Option<&str>,
        query: &str,
        limit: i64,
        offset: i64,
    ) -> anyhow::Result<(Vec<Conversation>, i64)> {
        let trimmed = query.trim();
        let like = if trimmed.is_empty() {
            None
        } else {
            Some(like_pattern(trimmed))
        };

        let rows = sqlx::query(
            &format!(
                "SELECT {CONV_COLS}, {TOKEN_COLS} \
                 FROM ( \
                     SELECT c.* FROM agent_rt.cv_conversation c \
                     WHERE c.tenant_id = $1 AND c.agent = $2 \
                       AND ($3::text IS NULL OR c.channel = $3) \
                       AND ($4::text IS NULL OR c.title ILIKE $4 OR EXISTS ( \
                           SELECT 1 FROM agent_rt.cv_message m \
                           WHERE m.tenant_id = c.tenant_id AND m.agent = c.agent \
                             AND m.conversation_id = c.id AND m.text ILIKE $4)) \
                     ORDER BY c.last_at DESC, c.id \
                     LIMIT $5 OFFSET $6 \
                 ) c {TOKEN_JOIN} \
                 ORDER BY c.last_at DESC, c.id"
            ),
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(channel)
        .bind(&like)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        let total: i64 = sqlx::query(
            "SELECT count(*) AS total \
             FROM agent_rt.cv_conversation c \
             WHERE c.tenant_id = $1 AND c.agent = $2 \
               AND ($3::text IS NULL OR c.channel = $3) \
               AND ($4::text IS NULL OR c.title ILIKE $4 OR EXISTS ( \
                   SELECT 1 FROM agent_rt.cv_message m \
                   WHERE m.tenant_id = c.tenant_id AND m.agent = c.agent \
                     AND m.conversation_id = c.id AND m.text ILIKE $4))",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(channel)
        .bind(&like)
        .fetch_one(&self.pool)
        .await?
        .try_get("total")?;

        let mut list = Vec::with_capacity(rows.len());
        for row in &rows {
            list.push(parse_conversation(row)?);
        }
        Ok((list, total))
    }

    async fn get(&self, conversation_id: &str) -> anyhow::Result<Option<Conversation>> {
        let row = sqlx::query(
            &format!(
                "SELECT {CONV_COLS}, {TOKEN_COLS} \
                 FROM agent_rt.cv_conversation c {TOKEN_JOIN} \
                 WHERE c.tenant_id = $1 AND c.agent = $2 AND c.id = $3"
            ),
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(conversation_id)
        .fetch_optional(&self.pool)
        .await?;

        match row {
            Some(r) => Ok(Some(parse_conversation(&r)?)),
            None => Ok(None),
        }
    }

    async fn messages(&self, conversation_id: &str, limit: i64) -> anyhow::Result<Vec<ConvMessage>> {
        let rows = sqlx::query(
            "SELECT seq, conversation_id, external_id, sender_id, sender_name, \
                    role, origin, at, text, answered \
             FROM ( \
                 SELECT * FROM agent_rt.cv_message \
                 WHERE tenant_id = $1 AND agent = $2 AND conversation_id = $3 \
                 ORDER BY at DESC, seq DESC \
                 LIMIT $4 \
             ) latest \
             ORDER BY at, seq",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(conversation_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            out.push(parse_message(row)?);
        }
        Ok(out)
    }

    async fn set_excluded(&self, conversation_id: &str, excluded: bool) -> anyhow::Result<bool> {
        let res = sqlx::query(
            "UPDATE agent_rt.cv_conversation SET excluded = $4 \
             WHERE tenant_id = $1 AND agent = $2 AND id = $3",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(conversation_id)
        .bind(excluded)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn delete(&self, conversation_id: &str) -> anyhow::Result<bool> {
        let res = sqlx::query(
            "DELETE FROM agent_rt.cv_conversation \
             WHERE tenant_id = $1 AND agent = $2 AND id = $3",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(conversation_id)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn delete_many(&self, conversation_ids: &[String]) -> anyhow::Result<i64> {
        if conversation_ids.is_empty() {
            return Ok(0);
        }
        let res = sqlx::query(
            "DELETE FROM agent_rt.cv_conversation \
             WHERE tenant_id = $1 AND agent = $2 AND id = ANY($3::text[])",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(conversation_ids)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() as i64)
    }

    async fn purge_before(&self, cutoff: DateTime<Utc>) -> anyhow::Result<i64> {
        let mut tx = self.pool.begin().await?;
        let res = sqlx::query(
            "DELETE FROM agent_rt.cv_message \
             WHERE tenant_id = $1 AND agent = $2 AND at < $3",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(cutoff)
        .execute(&mut *tx)
        .await?;

        let gone = res.rows_affected() as i64;
        if gone > 0 {
            sqlx::query(
                "UPDATE agent_rt.cv_conversation c \
                 SET message_count = s.n, first_at = s.first_at, last_at = s.last_at \
                 FROM ( \
                     SELECT conversation_id, count(*)::integer AS n, \
                            min(at) AS first_at, max(at) AS last_at \
                     FROM agent_rt.cv_message \
                     WHERE tenant_id = $1 AND agent = $2 \
                     GROUP BY conversation_id \
                 ) s \
                 WHERE c.tenant_id = $1 AND c.agent = $2 \
                   AND c.id = s.conversation_id AND c.message_count <> s.n",
            )
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .execute(&mut *tx)
            .await?;

            sqlx::query(
                "DELETE FROM agent_rt.cv_conversation c \
                 WHERE c.tenant_id = $1 AND c.agent = $2 AND NOT c.excluded \
                   AND NOT EXISTS ( \
                       SELECT 1 FROM agent_rt.cv_message m \
                       WHERE m.tenant_id = c.tenant_id AND m.agent = c.agent \
                         AND m.conversation_id = c.id)",
            )
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(gone)
    }

    async fn people(&self, channel: &str) -> anyhow::Result<Vec<Person>> {
        let rows = sqlx::query(
            "SELECT m.sender_id, \
                    (array_agg(m.sender_name ORDER BY m.at DESC) FILTER (WHERE m.sender_name <> ''))[1] AS name, \
                    count(*) AS messages, \
                    (array_agg(m.role ORDER BY m.at DESC))[1] AS role \
             FROM agent_rt.cv_message m \
             JOIN agent_rt.cv_conversation c \
               ON c.tenant_id = m.tenant_id AND c.agent = m.agent AND c.id = m.conversation_id \
             WHERE m.tenant_id = $1 AND m.agent = $2 AND c.channel = $3 AND m.origin = 'inbound' \
             GROUP BY m.sender_id \
             ORDER BY messages DESC, m.sender_id",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(channel)
        .fetch_all(&self.pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let sender_id: String = row.try_get("sender_id")?;
            let name: Option<String> = row.try_get("name")?;
            let messages: i64 = row.try_get("messages")?;
            let role_str: String = row.try_get("role")?;
            out.push(Person {
                sender_id,
                name: name.unwrap_or_default(),
                messages,
                role: ConvRole::from_db(&role_str),
            });
        }
        Ok(out)
    }

    async fn relabel(
        &self,
        channel: &str,
        sender_ids: &[String],
        role: ConvRole,
    ) -> anyhow::Result<i64> {
        if sender_ids.is_empty() {
            return Ok(0);
        }
        let res = sqlx::query(
            "UPDATE agent_rt.cv_message m \
             SET role = $5 \
             FROM agent_rt.cv_conversation c \
             WHERE m.tenant_id = $1 AND m.agent = $2 \
               AND c.tenant_id = m.tenant_id AND c.agent = m.agent \
               AND c.id = m.conversation_id AND c.channel = $3 \
               AND m.origin = 'inbound' AND m.sender_id = ANY($4::text[]) \
               AND m.role <> $5",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(channel)
        .bind(sender_ids)
        .bind(role.as_str())
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() as i64)
    }

    async fn to_cut(
        &self,
        idle_before: DateTime<Utc>,
        limit: i64,
    ) -> anyhow::Result<Vec<Conversation>> {
        let rows = sqlx::query(
            &format!(
                "SELECT {CONV_COLS}, {NO_TOKEN_COLS} \
                 FROM ( \
                     SELECT c.* FROM agent_rt.cv_conversation c \
                     WHERE c.tenant_id = $1 AND c.agent = $2 AND c.last_at <= $3 \
                       AND EXISTS ( \
                           SELECT 1 FROM agent_rt.cv_message m \
                           WHERE m.tenant_id = c.tenant_id AND m.agent = c.agent \
                             AND m.conversation_id = c.id AND m.seq > c.cut_upto) \
                     ORDER BY c.last_at, c.id \
                     LIMIT $4 \
                 ) c \
                 ORDER BY c.last_at, c.id"
            ),
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(idle_before)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            out.push(parse_conversation(row)?);
        }
        Ok(out)
    }

    async fn uncut_messages(
        &self,
        conversation_ids: &[String],
        limit: i64,
    ) -> anyhow::Result<HashMap<String, Vec<ConvMessage>>> {
        let mut found: HashMap<String, Vec<ConvMessage>> = conversation_ids
            .iter()
            .map(|cid| (cid.clone(), Vec::new()))
            .collect();
        if conversation_ids.is_empty() {
            return Ok(found);
        }

        let rows = sqlx::query(
            "SELECT m.seq, m.conversation_id, m.external_id, m.sender_id, m.sender_name, \
                    m.role, m.origin, m.at, m.text, m.answered \
             FROM agent_rt.cv_message m \
             JOIN agent_rt.cv_conversation c \
               ON c.tenant_id = m.tenant_id AND c.agent = m.agent AND c.id = m.conversation_id \
             WHERE m.tenant_id = $1 AND m.agent = $2 \
               AND m.conversation_id = ANY($3::text[]) AND m.seq > c.cut_upto \
             ORDER BY m.conversation_id, m.seq \
             LIMIT $4",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(conversation_ids)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        for row in &rows {
            let msg = parse_message(row)?;
            found
                .entry(msg.conversation_id.clone())
                .or_default()
                .push(msg);
        }
        Ok(found)
    }

    async fn mark_cut(&self, marks: &HashMap<String, i64>) -> anyhow::Result<()> {
        if marks.is_empty() {
            return Ok(());
        }
        let mut tx = self.pool.begin().await?;
        for (cid, &seq) in marks {
            sqlx::query(
                "UPDATE agent_rt.cv_conversation \
                 SET cut_upto = GREATEST(cut_upto, $4) \
                 WHERE tenant_id = $1 AND agent = $2 AND id = $3",
            )
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(cid)
            .bind(seq)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

fn parse_conversation(row: &PgRow) -> anyhow::Result<Conversation> {
    Ok(Conversation {
        id: row.try_get("id")?,
        channel: row.try_get("channel")?,
        external_id: row.try_get("external_id")?,
        is_group: row.try_get("is_group")?,
        title: row.try_get("title")?,
        excluded: row.try_get("excluded")?,
        message_count: row.try_get("message_count")?,
        first_at: row.try_get("first_at")?,
        last_at: row.try_get("last_at")?,
        turns: row.try_get("turns")?,
        input_tokens: row.try_get("input_tokens")?,
        output_tokens: row.try_get("output_tokens")?,
    })
}

fn parse_message(row: &PgRow) -> anyhow::Result<ConvMessage> {
    let role_str: String = row.try_get("role")?;
    let origin_str: String = row.try_get("origin")?;
    Ok(ConvMessage {
        seq: row.try_get("seq")?,
        conversation_id: row.try_get("conversation_id")?,
        message_id: row.try_get("external_id")?,
        sender_id: row.try_get("sender_id")?,
        sender_name: row.try_get("sender_name")?,
        role: ConvRole::from_db(&role_str),
        origin: origin_from_db(&origin_str),
        at: row.try_get("at")?,
        text: row.try_get("text")?,
        answered: row.try_get("answered")?,
    })
}
