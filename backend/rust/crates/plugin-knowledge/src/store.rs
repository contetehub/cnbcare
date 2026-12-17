//! PostgreSQL persistence for knowledge retrieval, BM25 keyword search (`tsvector`),
//! pgvector cosine search (`public.vector`), parent section loading, catalog, services,
//! embedding vector maintenance, and unanswered question gap tracking.
//!
//! Uses runtime `sqlx::query(...)` exclusively (no compile-time `sqlx::query!`).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{DateTime, NaiveDate, Utc};
use serde_json::Value;
use sqlx::{PgPool, Row};

use crate::models::{CatalogEntry, Chunk, Gap, Hit, Service, Source};
use crate::section::{in_section, SEPARATOR};

pub const BM25_K1: f64 = 1.2;
pub const BM25_B: f64 = 0.75;

const SQL_IN_FORCE: &str = "\
SELECT id, title, doc_code, kind, format, size, services, audience, processing, progress, error, \
       lifecycle, version, effective_from, effective_to, approved, approved_by, approved_at, chunk_count, \
       note, markdown, content_hash, supersedes, created_by, created_at, updated_at \
FROM agent_rt.kb_source \
WHERE tenant_id = $1 AND agent = $2 AND (doc_code = $3 OR id = $3) \
  AND processing = 'ready' AND lifecycle = 'active' \
  AND approved = true AND ($5 OR audience = 'patient') \
  AND (effective_from IS NULL OR effective_from <= $4) \
  AND (effective_to IS NULL OR effective_to >= $4) \
ORDER BY effective_from DESC NULLS LAST, created_at DESC \
LIMIT 1";

const SQL_CATALOG: &str = "\
SELECT DISTINCT ON (COALESCE(doc_code, id)) COALESCE(doc_code, id) AS code, title, audience \
FROM agent_rt.kb_source \
WHERE tenant_id = $1 AND agent = $2 \
  AND processing = 'ready' AND lifecycle = 'active' \
  AND approved = true \
  AND (effective_from IS NULL OR effective_from <= $3) \
  AND (effective_to IS NULL OR effective_to >= $3) \
ORDER BY COALESCE(doc_code, id), effective_from DESC NULLS LAST, created_at DESC \
LIMIT $4";

const SQL_SECTION_CHUNKS: &str = "\
SELECT c.id, c.source_id, c.ordinal, c.path, c.body, c.services, c.kind, c.embed_text, \
       false AS embedded \
FROM agent_rt.kb_chunk c \
WHERE c.tenant_id = $1 AND c.agent = $2 \
  AND c.source_id = ANY($3::text[]) \
  AND (c.path = ANY($4::text[]) OR c.path LIKE ANY($5::text[])) \
ORDER BY c.source_id, c.ordinal";

const SQL_SEARCH: &str = "\
WITH corpus AS MATERIALIZED ( \
    SELECT count(*)::double precision AS total, \
           COALESCE(NULLIF(avg(c.terms_len)::double precision, 0.0::double precision), 1.0::double precision) AS average \
    FROM agent_rt.kb_chunk c \
    JOIN agent_rt.kb_source s \
      ON s.tenant_id = c.tenant_id AND s.agent = c.agent AND s.id = c.source_id \
    WHERE c.tenant_id = $1 AND c.agent = $2 \
      AND s.processing = 'ready' AND s.lifecycle = 'active' \
      AND s.approved = true AND ($9 OR s.audience = 'patient') \
      AND (s.effective_from IS NULL OR s.effective_from <= $3) \
      AND (s.effective_to IS NULL OR s.effective_to >= $3) \
), \
rarity AS MATERIALIZED ( \
    SELECT w.term, \
           (SELECT count(*)::double precision \
            FROM agent_rt.kb_chunk c \
            JOIN agent_rt.kb_source s \
              ON s.tenant_id = c.tenant_id AND s.agent = c.agent AND s.id = c.source_id \
            WHERE c.tenant_id = $1 AND c.agent = $2 \
              AND s.processing = 'ready' AND s.lifecycle = 'active' \
              AND s.approved = true AND ($9 OR s.audience = 'patient') \
              AND (s.effective_from IS NULL OR s.effective_from <= $3) \
              AND (s.effective_to IS NULL OR s.effective_to >= $3) \
              AND c.terms @@ to_tsquery('simple', w.term)) AS containing \
    FROM unnest($4::text[]) AS w(term) \
), \
scored AS MATERIALIZED ( \
    SELECT c.id, \
           sum( \
               ln(1.0::double precision + (corpus.total - rarity.containing + 0.5::double precision) / (rarity.containing + 0.5::double precision)) \
               * counts.n * ($6::double precision + 1.0::double precision) \
               / (counts.n + $6::double precision * (1.0::double precision - $7::double precision + $7::double precision * c.terms_len::double precision / corpus.average)) \
           )::double precision AS score \
    FROM agent_rt.kb_chunk c \
    CROSS JOIN corpus \
    CROSS JOIN rarity \
    CROSS JOIN LATERAL (SELECT COALESCE((c.term_counts ->> rarity.term)::integer, 0)::double precision AS n) counts \
    JOIN agent_rt.kb_source s \
      ON s.tenant_id = c.tenant_id AND s.agent = c.agent AND s.id = c.source_id \
    WHERE c.tenant_id = $1 AND c.agent = $2 \
      AND s.processing = 'ready' AND s.lifecycle = 'active' \
      AND s.approved = true AND ($9 OR s.audience = 'patient') \
      AND (s.effective_from IS NULL OR s.effective_from <= $3) \
      AND (s.effective_to IS NULL OR s.effective_to >= $3) \
      AND c.terms @@ to_tsquery('simple', $5) \
      AND counts.n > 0 \
    GROUP BY c.id \
) \
SELECT c.id, c.source_id, c.ordinal, c.path, c.body, c.services, c.kind, c.embed_text, \
       false AS embedded, s.title, s.doc_code, scored.score \
FROM scored \
JOIN agent_rt.kb_chunk c ON c.tenant_id = $1 AND c.agent = $2 AND c.id = scored.id \
JOIN agent_rt.kb_source s ON s.tenant_id = c.tenant_id AND s.agent = c.agent AND s.id = c.source_id \
ORDER BY scored.score DESC, c.id \
LIMIT $8";

const SQL_VECTOR_SEARCH: &str = "\
SELECT c.id, c.source_id, c.ordinal, c.path, c.body, c.services, c.kind, c.embed_text, \
       true AS embedded, s.title, s.doc_code, \
       (1.0::double precision - (e.vector OPERATOR(public.<=>) $4::text::public.vector))::double precision AS score \
FROM agent_rt.kb_chunk c \
JOIN agent_rt.kb_source s ON s.tenant_id = c.tenant_id AND s.agent = c.agent AND s.id = c.source_id \
JOIN agent_rt.kb_embedding e ON e.tenant_id = c.tenant_id AND e.agent = c.agent \
     AND e.space = $3 AND e.text_hash = c.embed_hash \
WHERE c.tenant_id = $1 AND c.agent = $2 \
  AND s.processing = 'ready' AND s.lifecycle = 'active' \
  AND s.approved = true AND ($8 OR s.audience = 'patient') \
  AND (s.effective_from IS NULL OR s.effective_from <= $5) \
  AND (s.effective_to IS NULL OR s.effective_to >= $5) \
  AND (1.0::double precision - (e.vector OPERATOR(public.<=>) $4::text::public.vector)) >= $6 \
ORDER BY e.vector OPERATOR(public.<=>) $4::text::public.vector, c.id \
LIMIT $7";

const SQL_MISSING_VECTORS: &str = "\
SELECT DISTINCT ON (c.embed_hash) c.embed_hash, c.embed_text \
FROM agent_rt.kb_chunk c \
JOIN agent_rt.kb_source s ON s.tenant_id = c.tenant_id AND s.agent = c.agent AND s.id = c.source_id \
WHERE c.tenant_id = $1 AND c.agent = $2 AND c.embed_hash <> '' \
  AND s.processing = 'ready' AND s.lifecycle = 'active' \
  AND NOT EXISTS ( \
      SELECT 1 FROM agent_rt.kb_embedding e \
      WHERE e.tenant_id = c.tenant_id AND e.agent = c.agent \
        AND e.space = $3 AND e.text_hash = c.embed_hash \
  ) \
ORDER BY c.embed_hash \
LIMIT $4";

const SQL_MISSING_COUNT: &str = "\
SELECT count(*) \
FROM agent_rt.kb_chunk c \
JOIN agent_rt.kb_source s ON s.tenant_id = c.tenant_id AND s.agent = c.agent AND s.id = c.source_id \
WHERE c.tenant_id = $1 AND c.agent = $2 AND c.embed_hash <> '' \
  AND s.processing = 'ready' AND s.lifecycle = 'active' \
  AND NOT EXISTS ( \
      SELECT 1 FROM agent_rt.kb_embedding e \
      WHERE e.tenant_id = c.tenant_id AND e.agent = c.agent \
        AND e.space = $3 AND e.text_hash = c.embed_hash \
  )";

const SQL_SAVE_VECTOR: &str = "\
INSERT INTO agent_rt.kb_embedding (tenant_id, agent, space, text_hash, vector) \
VALUES ($1, $2, $3, $4, $5::text::public.vector) \
ON CONFLICT DO NOTHING";

const SQL_VECTOR_COUNTS: &str = "\
SELECT c.source_id, count(*) \
FROM agent_rt.kb_chunk c \
JOIN agent_rt.kb_embedding e ON e.tenant_id = c.tenant_id AND e.agent = c.agent \
     AND e.space = $3 AND e.text_hash = c.embed_hash \
WHERE c.tenant_id = $1 AND c.agent = $2 \
GROUP BY c.source_id";

const SQL_CLEAR_VECTORS: &str = "\
DELETE FROM agent_rt.kb_embedding \
WHERE tenant_id = $1 AND agent = $2 AND space = $3";

const SQL_DROP_STALE: &str = "\
DELETE FROM agent_rt.kb_embedding e \
WHERE e.tenant_id = $1 AND e.agent = $2 \
  AND (e.space <> $3 OR NOT EXISTS ( \
      SELECT 1 FROM agent_rt.kb_chunk c \
      WHERE c.tenant_id = e.tenant_id AND c.agent = e.agent AND c.embed_hash = e.text_hash \
  ))";

const SQL_SERVICES: &str = "\
SELECT id, code, name, aliases, description, branches, enabled \
FROM agent_rt.kb_service \
WHERE tenant_id = $1 AND agent = $2 \
ORDER BY code";

const SQL_RECORD_GAP: &str = "\
INSERT INTO agent_rt.kb_gap (tenant_id, agent, id, folded, question, count, channel, last_asked_at, state) \
VALUES ($1, $2, $3, $4, $5, 1, $6, $7, 'open') \
ON CONFLICT (tenant_id, agent, folded) DO UPDATE SET \
    count = agent_rt.kb_gap.count + 1, \
    channel = EXCLUDED.channel, \
    last_asked_at = EXCLUDED.last_asked_at, \
    state = CASE WHEN agent_rt.kb_gap.state = 'answered' THEN 'open' ELSE agent_rt.kb_gap.state END";

pub struct PostgresKnowledgeStore {
    pool: PgPool,
    tenant_id: String,
    agent: String,
    tables_ready: AtomicBool,
}

impl PostgresKnowledgeStore {
    pub fn new(pool: PgPool, tenant_id: impl Into<String>, agent: impl Into<String>) -> Self {
        Self {
            pool,
            tenant_id: tenant_id.into(),
            agent: agent.into(),
            tables_ready: AtomicBool::new(false),
        }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub fn tenant_id(&self) -> &str {
        &self.tenant_id
    }

    pub fn agent(&self) -> &str {
        &self.agent
    }

    /// Checks once that `agent_rt.kb_source` exists (plugin migrations applied).
    pub async fn require_ready(&self) -> anyhow::Result<()> {
        if self.tables_ready.load(Ordering::Relaxed) {
            return Ok(());
        }
        let exists: Option<String> =
            sqlx::query_scalar("SELECT to_regclass('agent_rt.kb_source')::text")
                .fetch_one(&self.pool)
                .await?;
        if exists.is_none() {
            anyhow::bail!(
                "Bảng kho tri thức (agent_rt.kb_*) chưa được khởi tạo; hãy chạy migration plugin."
            );
        }
        self.tables_ready.store(true, Ordering::Relaxed);
        Ok(())
    }

    pub async fn in_force(
        &self,
        code: &str,
        as_of: NaiveDate,
        include_staff: bool,
    ) -> anyhow::Result<Option<Source>> {
        let row = sqlx::query(SQL_IN_FORCE)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(code)
            .bind(as_of)
            .bind(include_staff)
            .fetch_optional(&self.pool)
            .await?;
        row.map(row_to_source).transpose()
    }

    pub async fn catalog(&self, as_of: NaiveDate, limit: i64) -> anyhow::Result<Vec<CatalogEntry>> {
        let rows = sqlx::query(SQL_CATALOG)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(as_of)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(CatalogEntry {
                code: row.try_get("code")?,
                title: row.try_get("title")?,
                audience: row.try_get("audience")?,
            });
        }
        Ok(out)
    }

    pub async fn section_chunks(&self, sections: &[(String, String)]) -> anyhow::Result<Vec<Chunk>> {
        if sections.is_empty() {
            return Ok(Vec::new());
        }
        let source_ids: Vec<String> = sections
            .iter()
            .map(|(sid, _)| sid.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let parents: Vec<String> = sections
            .iter()
            .map(|(_, p)| p.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let likes: Vec<String> = parents
            .iter()
            .map(|p| like_prefix(&format!("{p}{SEPARATOR}")))
            .collect();

        let rows = sqlx::query(SQL_SECTION_CHUNKS)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(&source_ids)
            .bind(&parents)
            .bind(&likes)
            .fetch_all(&self.pool)
            .await?;

        let wanted: HashSet<(&str, &str)> = sections
            .iter()
            .map(|(s, p)| (s.as_str(), p.as_str()))
            .collect();

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let chunk = row_to_chunk(&row)?;
            let keep = wanted
                .iter()
                .any(|&(sid, parent)| sid == chunk.source_id && in_section(&chunk.path, parent));
            if keep {
                out.push(chunk);
            }
        }
        Ok(out)
    }

    pub async fn search(
        &self,
        terms: &[String],
        as_of: NaiveDate,
        limit: i64,
        include_staff: bool,
    ) -> anyhow::Result<Vec<Hit>> {
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let mut seen = HashSet::new();
        let mut distinct = Vec::with_capacity(terms.len());
        for term in terms {
            if !term.is_empty() && seen.insert(term.as_str()) {
                distinct.push(term.clone());
            }
        }
        if distinct.is_empty() {
            return Ok(Vec::new());
        }
        let tsquery = distinct.join(" | ");

        let rows = sqlx::query(SQL_SEARCH)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(as_of)
            .bind(&distinct)
            .bind(&tsquery)
            .bind(BM25_K1)
            .bind(BM25_B)
            .bind(limit)
            .bind(include_staff)
            .fetch_all(&self.pool)
            .await?;

        rows.into_iter().map(row_to_hit).collect()
    }

    pub async fn vector_search(
        &self,
        space: &str,
        vector: &[f32],
        as_of: NaiveDate,
        limit: i64,
        min_similarity: f64,
        include_staff: bool,
    ) -> anyhow::Result<Vec<Hit>> {
        let vec_lit = vector_literal(vector);
        let rows = sqlx::query(SQL_VECTOR_SEARCH)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(space)
            .bind(&vec_lit)
            .bind(as_of)
            .bind(min_similarity)
            .bind(limit)
            .bind(include_staff)
            .fetch_all(&self.pool)
            .await?;

        rows.into_iter().map(row_to_hit).collect()
    }

    pub async fn missing_vectors(
        &self,
        space: &str,
        limit: i64,
    ) -> anyhow::Result<Vec<(String, String)>> {
        let rows = sqlx::query(SQL_MISSING_VECTORS)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(space)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push((row.try_get("embed_hash")?, row.try_get("embed_text")?));
        }
        Ok(out)
    }

    pub async fn missing_count(&self, space: &str) -> anyhow::Result<i64> {
        let count: i64 = sqlx::query_scalar(SQL_MISSING_COUNT)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(space)
            .fetch_one(&self.pool)
            .await?;
        Ok(count)
    }

    pub async fn save_vectors(
        &self,
        space: &str,
        items: &[(String, Vec<f32>)],
    ) -> anyhow::Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let mut tx = self.pool.begin().await?;
        for (text_hash, vector) in items {
            let vec_lit = vector_literal(vector);
            sqlx::query(SQL_SAVE_VECTOR)
                .bind(&self.tenant_id)
                .bind(&self.agent)
                .bind(space)
                .bind(text_hash)
                .bind(&vec_lit)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn vector_counts(&self, space: &str) -> anyhow::Result<HashMap<String, i64>> {
        let rows = sqlx::query(SQL_VECTOR_COUNTS)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(space)
            .fetch_all(&self.pool)
            .await?;
        let mut out = HashMap::with_capacity(rows.len());
        for row in rows {
            let source_id: String = row.try_get(0)?;
            let count: i64 = row.try_get(1)?;
            out.insert(source_id, count);
        }
        Ok(out)
    }

    pub async fn clear_vectors(&self, space: &str) -> anyhow::Result<u64> {
        let res = sqlx::query(SQL_CLEAR_VECTORS)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(space)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected())
    }

    pub async fn drop_stale_vectors(&self, space: &str) -> anyhow::Result<u64> {
        let res = sqlx::query(SQL_DROP_STALE)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(space)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected())
    }

    pub async fn services(&self) -> anyhow::Result<Vec<Service>> {
        let rows = sqlx::query(SQL_SERVICES)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .fetch_all(&self.pool)
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(Service {
                id: row.try_get("id")?,
                code: row.try_get("code")?,
                name: row.try_get("name")?,
                aliases: row.try_get("aliases")?,
                description: row.try_get("description")?,
                branches: row.try_get("branches")?,
                enabled: row.try_get("enabled")?,
            });
        }
        Ok(out)
    }

    pub async fn record_gap(&self, gap: &Gap) -> anyhow::Result<()> {
        sqlx::query(SQL_RECORD_GAP)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(&gap.id)
            .bind(&gap.folded)
            .bind(&gap.question)
            .bind(&gap.channel)
            .bind(gap.last_asked_at)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

pub fn vector_literal(vector: &[f32]) -> String {
    let mut out = String::with_capacity(vector.len() * 12 + 2);
    out.push('[');
    for (idx, val) in vector.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        use std::fmt::Write;
        let _ = write!(&mut out, "{val}");
    }
    out.push(']');
    out
}

fn like_prefix(prefix: &str) -> String {
    let mut escaped = String::with_capacity(prefix.len() + 4);
    for ch in prefix.chars() {
        match ch {
            '\\' | '%' | '_' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            other => escaped.push(other),
        }
    }
    escaped.push('%');
    escaped
}

fn row_to_chunk(row: &sqlx::postgres::PgRow) -> anyhow::Result<Chunk> {
    Ok(Chunk {
        id: row.try_get("id")?,
        source_id: row.try_get("source_id")?,
        ordinal: row.try_get("ordinal")?,
        path: row.try_get("path")?,
        body: row.try_get("body")?,
        services: row.try_get("services")?,
        kind: row.try_get("kind")?,
        embedded: row.try_get("embedded")?,
        embed_text: row.try_get("embed_text")?,
    })
}

fn row_to_hit(row: sqlx::postgres::PgRow) -> anyhow::Result<Hit> {
    let chunk = row_to_chunk(&row)?;
    Ok(Hit {
        chunk,
        source_title: row.try_get("title")?,
        doc_code: row.try_get("doc_code")?,
        score: row.try_get("score")?,
    })
}

fn row_to_source(row: sqlx::postgres::PgRow) -> anyhow::Result<Source> {
    let progress: Value = row.try_get("progress")?;
    let chunks = progress
        .get("chunks")
        .and_then(Value::as_i64)
        .unwrap_or(0) as i32;
    let labelled = progress
        .get("labelled")
        .and_then(Value::as_i64)
        .unwrap_or(0) as i32;
    let embedded = progress
        .get("embedded")
        .and_then(Value::as_i64)
        .unwrap_or(0) as i32;
    let approved_at: Option<DateTime<Utc>> = row.try_get("approved_at")?;
    let created_at: Option<DateTime<Utc>> = row.try_get("created_at")?;
    let updated_at: Option<DateTime<Utc>> = row.try_get("updated_at")?;

    Ok(Source {
        id: row.try_get("id")?,
        title: row.try_get("title")?,
        doc_code: row.try_get("doc_code")?,
        kind: row.try_get("kind")?,
        format: row.try_get("format")?,
        size: row.try_get("size")?,
        audience: row.try_get("audience")?,
        lifecycle: row.try_get("lifecycle")?,
        content_hash: row.try_get("content_hash")?,
        created_by: row.try_get("created_by")?,
        markdown: row.try_get("markdown")?,
        services: row.try_get("services")?,
        processing: row.try_get("processing")?,
        chunks,
        labelled,
        embedded,
        error: row.try_get("error")?,
        version: row.try_get("version")?,
        effective_from: row.try_get("effective_from")?,
        effective_to: row.try_get("effective_to")?,
        approved: row.try_get("approved")?,
        approved_by: row.try_get("approved_by")?,
        approved_at,
        chunk_count: row.try_get("chunk_count")?,
        note: row.try_get("note")?,
        supersedes: row.try_get("supersedes")?,
        created_at,
        updated_at,
    })
}
