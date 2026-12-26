//! PostgreSQL store for scenario episodes and their pgvector embeddings
//! (`agent_rt.cv_episode`, `agent_rt.cv_episode_vector`).
//!
//! Uses runtime `sqlx::query(...)` exclusively (no compile-time `query!` macros) and
//! `OPERATOR(public.<=>) $N::text::public.vector` for cosine distance queries.

use std::collections::HashSet;

use async_trait::async_trait;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::episodes::Draft;
use crate::scenario_models::{episode_id, Counts, Episode, Hit, HitHow, Reach};
use crate::store::like_pattern;
use crate::words::terms;

/// A keyword hit needs this share of the shorter of the two term lists in common.
pub const SEARCH_FLOOR: f64 = 0.5;
pub const MIN_SHARED_TERMS: usize = 2;

#[async_trait]
pub trait EpisodeStore: Send + Sync {
    /// Stores the episode; returns `(episode, created)` where `created` is `false` when it
    /// already existed or joined an episode with the same fingerprint.
    async fn add(
        &self,
        draft: &Draft,
        channel: &str,
        plugin: &str,
        conversation_id: &str,
    ) -> anyhow::Result<(Episode, bool)>;

    async fn episodes(
        &self,
        channel: Option<&str>,
        query: &str,
        limit: i64,
        offset: i64,
    ) -> anyhow::Result<(Vec<Episode>, i64)>;

    async fn get(&self, episode_id: &str) -> anyhow::Result<Option<Episode>>;

    async fn set_enabled(&self, episode_id: &str, enabled: bool) -> anyhow::Result<bool>;

    async fn delete(&self, episode_id: &str) -> anyhow::Result<bool>;

    /// Deletes the episodes cut from these conversations (vectors cascade); returns how many.
    async fn delete_of_conversations(&self, conversation_ids: &[String]) -> anyhow::Result<i64>;

    async fn search_words(
        &self,
        query_terms: &[String],
        reach: &Reach,
        limit: usize,
    ) -> anyhow::Result<Vec<Hit>>;

    async fn search_vector(
        &self,
        space: &str,
        vector: &[f32],
        reach: &Reach,
        limit: usize,
        min_similarity: f64,
    ) -> anyhow::Result<Vec<Hit>>;

    /// `(id, ask)` of episodes with no vector in `space`.
    async fn missing_vectors(&self, space: &str, limit: i64) -> anyhow::Result<Vec<(String, String)>>;

    async fn save_vectors(
        &self,
        space: &str,
        items: &[(String, Vec<f32>)],
    ) -> anyhow::Result<()>;

    /// Joins the episode into the most similar other episode of its channel when similarity is
    /// at least `min_similarity`; returns the target id or `None`.
    async fn merge_into_nearest(
        &self,
        episode_id: &str,
        space: &str,
        min_similarity: f64,
    ) -> anyhow::Result<Option<String>>;

    async fn counts(&self, space: Option<&str>) -> anyhow::Result<Counts>;
}

/// pgvector's text form `[x1,x2,...]`, cast to `public.vector` in SQL.
pub fn vector_literal(vector: &[f32]) -> String {
    let mut out = String::with_capacity(vector.len() * 10 + 2);
    out.push('[');
    for (idx, x) in vector.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(&x.to_string());
    }
    out.push(']');
    out
}

#[derive(Clone)]
pub struct PostgresEpisodeStore {
    pool: PgPool,
    tenant_id: String,
    agent: String,
}

impl PostgresEpisodeStore {
    pub fn new(pool: PgPool, tenant_id: impl Into<String>, agent: impl Into<String>) -> Self {
        Self {
            pool,
            tenant_id: tenant_id.into(),
            agent: agent.into(),
        }
    }
}

#[async_trait]
impl EpisodeStore for PostgresEpisodeStore {
    async fn add(
        &self,
        draft: &Draft,
        channel: &str,
        plugin: &str,
        conversation_id: &str,
    ) -> anyhow::Result<(Episode, bool)> {
        let new_id = episode_id(conversation_id, draft.first_seq);
        let transcript_json = Value::Array(
            draft
                .transcript
                .iter()
                .map(|(role, line)| json!([role, line]))
                .collect(),
        );
        let terms_str = terms(&draft.ask).join(" ");

        let mut tx = self.pool.begin().await?;

        let exists = sqlx::query(
            "SELECT 1 FROM agent_rt.cv_episode \
             WHERE tenant_id = $1 AND agent = $2 AND id = $3",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(&new_id)
        .fetch_optional(&mut *tx)
        .await?;

        let (created, kept_id) = if exists.is_some() {
            (false, new_id.clone())
        } else {
            let joined = sqlx::query(
                "UPDATE agent_rt.cv_episode \
                 SET repeats = repeats + 1, \
                     transcript = $5, \
                     ended_at = GREATEST(ended_at, $6), \
                     updated_at = now() \
                 WHERE tenant_id = $1 AND agent = $2 AND channel = $3 AND fingerprint = $4 \
                 RETURNING id",
            )
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(channel)
            .bind(&draft.fingerprint)
            .bind(&transcript_json)
            .bind(draft.ended_at)
            .fetch_optional(&mut *tx)
            .await?;

            if let Some(row) = joined {
                let target_id: String = row.try_get("id")?;
                (false, target_id)
            } else {
                sqlx::query(
                    "INSERT INTO agent_rt.cv_episode \
                     (tenant_id, agent, id, channel, plugin, conversation_id, started_at, \
                      ended_at, first_seq, last_seq, ask, transcript, fingerprint, terms) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, \
                             to_tsvector('simple', $14)) \
                     ON CONFLICT (tenant_id, agent, id) DO NOTHING",
                )
                .bind(&self.tenant_id)
                .bind(&self.agent)
                .bind(&new_id)
                .bind(channel)
                .bind(plugin)
                .bind(conversation_id)
                .bind(draft.started_at)
                .bind(draft.ended_at)
                .bind(draft.first_seq)
                .bind(draft.last_seq)
                .bind(&draft.ask)
                .bind(&transcript_json)
                .bind(&draft.fingerprint)
                .bind(&terms_str)
                .execute(&mut *tx)
                .await?;
                (true, new_id.clone())
            }
        };

        let row = sqlx::query(
            "SELECT e.id, e.channel, e.plugin, e.conversation_id, e.started_at, e.ended_at, \
                    e.first_seq, e.last_seq, e.ask, e.transcript, e.fingerprint, e.repeats, \
                    e.enabled, e.updated_at \
             FROM agent_rt.cv_episode e \
             WHERE e.tenant_id = $1 AND e.agent = $2 AND e.id = $3",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(&kept_id)
        .fetch_one(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok((parse_episode(&row)?, created))
    }

    async fn episodes(
        &self,
        channel: Option<&str>,
        query: &str,
        limit: i64,
        offset: i64,
    ) -> anyhow::Result<(Vec<Episode>, i64)> {
        let trimmed = query.trim();
        let like = if trimmed.is_empty() {
            None
        } else {
            Some(like_pattern(trimmed))
        };

        let rows = sqlx::query(
            "SELECT e.id, e.channel, e.plugin, e.conversation_id, e.started_at, e.ended_at, \
                    e.first_seq, e.last_seq, e.ask, e.transcript, e.fingerprint, e.repeats, \
                    e.enabled, e.updated_at \
             FROM agent_rt.cv_episode e \
             WHERE e.tenant_id = $1 AND e.agent = $2 \
               AND ($3::text IS NULL OR e.channel = $3) \
               AND ($4::text IS NULL OR e.ask ILIKE $4 OR CAST(e.transcript AS text) ILIKE $4) \
             ORDER BY e.updated_at DESC, e.id \
             LIMIT $5 OFFSET $6",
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
             FROM agent_rt.cv_episode e \
             WHERE e.tenant_id = $1 AND e.agent = $2 \
               AND ($3::text IS NULL OR e.channel = $3) \
               AND ($4::text IS NULL OR e.ask ILIKE $4 OR CAST(e.transcript AS text) ILIKE $4)",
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
            list.push(parse_episode(row)?);
        }
        Ok((list, total))
    }

    async fn get(&self, episode_id: &str) -> anyhow::Result<Option<Episode>> {
        let row = sqlx::query(
            "SELECT e.id, e.channel, e.plugin, e.conversation_id, e.started_at, e.ended_at, \
                    e.first_seq, e.last_seq, e.ask, e.transcript, e.fingerprint, e.repeats, \
                    e.enabled, e.updated_at \
             FROM agent_rt.cv_episode e \
             WHERE e.tenant_id = $1 AND e.agent = $2 AND e.id = $3",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(episode_id)
        .fetch_optional(&self.pool)
        .await?;

        match row {
            Some(r) => Ok(Some(parse_episode(&r)?)),
            None => Ok(None),
        }
    }

    async fn set_enabled(&self, episode_id: &str, enabled: bool) -> anyhow::Result<bool> {
        let res = sqlx::query(
            "UPDATE agent_rt.cv_episode SET enabled = $4 \
             WHERE tenant_id = $1 AND agent = $2 AND id = $3",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(episode_id)
        .bind(enabled)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn delete(&self, episode_id: &str) -> anyhow::Result<bool> {
        let res = sqlx::query(
            "DELETE FROM agent_rt.cv_episode \
             WHERE tenant_id = $1 AND agent = $2 AND id = $3",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(episode_id)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn delete_of_conversations(&self, conversation_ids: &[String]) -> anyhow::Result<i64> {
        if conversation_ids.is_empty() {
            return Ok(0);
        }
        let res = sqlx::query(
            "DELETE FROM agent_rt.cv_episode \
             WHERE tenant_id = $1 AND agent = $2 AND conversation_id = ANY($3::text[])",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(conversation_ids)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() as i64)
    }

    async fn search_words(
        &self,
        query_terms: &[String],
        reach: &Reach,
        limit: usize,
    ) -> anyhow::Result<Vec<Hit>> {
        if query_terms.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let tsquery = query_terms.join(" | ");
        let fetch_limit = (limit.saturating_mul(4)) as i64;

        let rows = sqlx::query(
            "SELECT e.id, e.channel, e.plugin, e.conversation_id, e.started_at, e.ended_at, \
                    e.first_seq, e.last_seq, e.ask, e.transcript, e.fingerprint, e.repeats, \
                    e.enabled, e.updated_at, ts_rank_cd(e.terms, q.query) AS score \
             FROM agent_rt.cv_episode e \
             CROSS JOIN (SELECT to_tsquery('simple', $3) AS query) q \
             WHERE e.tenant_id = $1 AND e.agent = $2 AND e.enabled \
               AND ($4::text IS NULL OR e.channel = $4) \
               AND ($5::text IS NULL OR e.plugin = $5) \
               AND e.terms @@ q.query \
             ORDER BY score DESC, e.repeats DESC, e.id \
             LIMIT $6",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(&tsquery)
        .bind(reach.channel.as_deref())
        .bind(reach.plugin.as_deref())
        .bind(fetch_limit)
        .fetch_all(&self.pool)
        .await?;

        let wanted: HashSet<&str> = query_terms.iter().map(String::as_str).collect();
        let mut hits = Vec::new();
        for row in &rows {
            let episode = parse_episode(row)?;
            let have_vec = terms(&episode.ask);
            let have: HashSet<&str> = have_vec.iter().map(String::as_str).collect();
            let shared = wanted.intersection(&have).count();
            let denom = wanted.len().min(have.len()).max(1);
            let share = (shared as f64) / (denom as f64);
            if shared >= MIN_SHARED_TERMS && share >= SEARCH_FLOOR {
                hits.push(Hit {
                    episode,
                    score: share,
                    how: HitHow::Words,
                });
            }
        }

        hits.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| b.episode.repeats.cmp(&a.episode.repeats))
        });
        hits.truncate(limit);
        Ok(hits)
    }

    async fn search_vector(
        &self,
        space: &str,
        vector: &[f32],
        reach: &Reach,
        limit: usize,
        min_similarity: f64,
    ) -> anyhow::Result<Vec<Hit>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let vec_lit = vector_literal(vector);
        let rows = sqlx::query(
            "SELECT e.id, e.channel, e.plugin, e.conversation_id, e.started_at, e.ended_at, \
                    e.first_seq, e.last_seq, e.ask, e.transcript, e.fingerprint, e.repeats, \
                    e.enabled, e.updated_at, \
                    (1.0 - (v.vector OPERATOR(public.<=>) $4::text::public.vector))::double precision AS score \
             FROM agent_rt.cv_episode e \
             JOIN agent_rt.cv_episode_vector v \
               ON v.tenant_id = e.tenant_id AND v.agent = e.agent \
              AND v.episode_id = e.id AND v.space = $3 \
             WHERE e.tenant_id = $1 AND e.agent = $2 AND e.enabled \
               AND ($5::text IS NULL OR e.channel = $5) \
               AND ($6::text IS NULL OR e.plugin = $6) \
               AND (1.0 - (v.vector OPERATOR(public.<=>) $4::text::public.vector)) >= $7 \
             ORDER BY v.vector OPERATOR(public.<=>) $4::text::public.vector, e.id \
             LIMIT $8",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(space)
        .bind(&vec_lit)
        .bind(reach.channel.as_deref())
        .bind(reach.plugin.as_deref())
        .bind(min_similarity)
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await?;

        let mut hits = Vec::with_capacity(rows.len());
        for row in &rows {
            let episode = parse_episode(row)?;
            let score: f64 = row.try_get("score")?;
            hits.push(Hit {
                episode,
                score,
                how: HitHow::Meaning,
            });
        }
        Ok(hits)
    }

    async fn missing_vectors(&self, space: &str, limit: i64) -> anyhow::Result<Vec<(String, String)>> {
        let rows = sqlx::query(
            "SELECT e.id, e.ask \
             FROM agent_rt.cv_episode e \
             WHERE e.tenant_id = $1 AND e.agent = $2 \
               AND NOT EXISTS ( \
                   SELECT 1 FROM agent_rt.cv_episode_vector v \
                   WHERE v.tenant_id = e.tenant_id AND v.agent = e.agent \
                     AND v.episode_id = e.id AND v.space = $3) \
             ORDER BY e.updated_at, e.id \
             LIMIT $4",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(space)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let id: String = row.try_get("id")?;
            let ask: String = row.try_get("ask")?;
            out.push((id, ask));
        }
        Ok(out)
    }

    async fn save_vectors(
        &self,
        space: &str,
        items: &[(String, Vec<f32>)],
    ) -> anyhow::Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let mut tx = self.pool.begin().await?;
        for (item_id, vector) in items {
            let vec_lit = vector_literal(vector);
            sqlx::query(
                "INSERT INTO agent_rt.cv_episode_vector (tenant_id, agent, space, episode_id, vector) \
                 SELECT $1, $2, $3, e.id, $5::text::public.vector \
                 FROM agent_rt.cv_episode e \
                 WHERE e.tenant_id = $1 AND e.agent = $2 AND e.id = $4 \
                 ON CONFLICT DO NOTHING",
            )
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(space)
            .bind(item_id)
            .bind(&vec_lit)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn merge_into_nearest(
        &self,
        episode_id: &str,
        space: &str,
        min_similarity: f64,
    ) -> anyhow::Result<Option<String>> {
        let mut tx = self.pool.begin().await?;
        let nearest = sqlx::query(
            "SELECT o.id, \
                    (1.0 - (w.vector OPERATOR(public.<=>) v.vector))::double precision AS score \
             FROM agent_rt.cv_episode_vector v \
             JOIN agent_rt.cv_episode me \
               ON me.tenant_id = v.tenant_id AND me.agent = v.agent AND me.id = v.episode_id \
             JOIN agent_rt.cv_episode o \
               ON o.tenant_id = me.tenant_id AND o.agent = me.agent \
              AND o.id <> me.id AND o.channel = me.channel \
             JOIN agent_rt.cv_episode_vector w \
               ON w.tenant_id = o.tenant_id AND w.agent = o.agent \
              AND w.episode_id = o.id AND w.space = v.space \
             WHERE v.tenant_id = $1 AND v.agent = $2 AND v.episode_id = $3 AND v.space = $4 \
             ORDER BY w.vector OPERATOR(public.<=>) v.vector \
             LIMIT 1",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(episode_id)
        .bind(space)
        .fetch_optional(&mut *tx)
        .await?;

        let Some(row) = nearest else {
            return Ok(None);
        };
        let score: f64 = row.try_get("score")?;
        if score < min_similarity {
            return Ok(None);
        }
        let target: String = row.try_get("id")?;

        sqlx::query(
            "UPDATE agent_rt.cv_episode t \
             SET repeats = t.repeats + s.repeats, \
                 transcript = s.transcript, \
                 ended_at = GREATEST(t.ended_at, s.ended_at), \
                 updated_at = now() \
             FROM agent_rt.cv_episode s \
             WHERE t.tenant_id = $1 AND t.agent = $2 AND t.id = $3 \
               AND s.tenant_id = t.tenant_id AND s.agent = t.agent AND s.id = $4",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(&target)
        .bind(episode_id)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "DELETE FROM agent_rt.cv_episode \
             WHERE tenant_id = $1 AND agent = $2 AND id = $3",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(episode_id)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(Some(target))
    }

    async fn counts(&self, space: Option<&str>) -> anyhow::Result<Counts> {
        let row = sqlx::query(
            "SELECT count(*) AS total, \
                    count(*) FILTER (WHERE NOT EXISTS ( \
                        SELECT 1 FROM agent_rt.cv_episode_vector v \
                        WHERE v.tenant_id = e.tenant_id AND v.agent = e.agent \
                          AND v.episode_id = e.id AND v.space = $3::text \
                    )) AS without_vector \
             FROM agent_rt.cv_episode e \
             WHERE e.tenant_id = $1 AND e.agent = $2",
        )
        .bind(&self.tenant_id)
        .bind(&self.agent)
        .bind(space)
        .fetch_one(&self.pool)
        .await?;

        let total: i64 = row.try_get("total")?;
        let without_vector: i64 = if space.is_none() {
            0
        } else {
            row.try_get("without_vector")?
        };
        Ok(Counts {
            episodes: total,
            without_vector,
        })
    }
}

fn parse_episode(row: &PgRow) -> anyhow::Result<Episode> {
    let raw: Value = row.try_get("transcript")?;
    let transcript = parse_transcript(&raw);
    Ok(Episode {
        id: row.try_get("id")?,
        channel: row.try_get("channel")?,
        plugin: row.try_get("plugin")?,
        conversation_id: row.try_get("conversation_id")?,
        started_at: row.try_get("started_at")?,
        ended_at: row.try_get("ended_at")?,
        first_seq: row.try_get("first_seq")?,
        last_seq: row.try_get("last_seq")?,
        ask: row.try_get("ask")?,
        transcript,
        fingerprint: row.try_get("fingerprint")?,
        repeats: row.try_get("repeats")?,
        enabled: row.try_get("enabled")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn parse_transcript(raw: &Value) -> Vec<(String, String)> {
    let parsed: Option<Value> = if let Some(s) = raw.as_str() {
        serde_json::from_str(s).ok()
    } else {
        None
    };
    let arr_val = parsed.as_ref().unwrap_or(raw);
    let Some(items) = arr_val.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if let Some(pair) = item.as_array() {
            if pair.len() >= 2 {
                let role = pair[0].as_str().unwrap_or_default().to_string();
                let line = pair[1].as_str().unwrap_or_default().to_string();
                out.push((role, line));
            }
        }
    }
    out
}
