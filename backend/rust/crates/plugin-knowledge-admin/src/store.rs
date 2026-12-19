//! Runtime SQL (`sqlx::query(...)`) admin persistence over `agent_rt.kb_*`,
//! reusing `plugin_knowledge::PostgresKnowledgeStore` for shared pool, scoping,
//! readiness checks, and retrieval/vector methods.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use plugin_knowledge::{fold, terms, Chunk, Gap, PostgresKnowledgeStore, Service, Source};

use crate::models::{Event, SourceFilter};

/// Heading words are repeated this many times when indexing BM25 keyword terms.
pub const HEADING_WEIGHT: usize = 2;

const SQL_UPSERT_SOURCE: &str = "\
INSERT INTO agent_rt.kb_source ( \
    tenant_id, agent, id, title, doc_code, kind, format, size, services, \
    audience, processing, progress, error, lifecycle, version, effective_from, effective_to, \
    approved, approved_by, approved_at, chunk_count, note, markdown, content_hash, supersedes, created_by \
) VALUES ( \
    $1, $2, $3, $4, $5, $6, $7, $8, $9, \
    $10, $11, $12::jsonb, $13, $14, $15, $16, $17, \
    $18, $19, $20, $21, $22, $23, $24, $25, $26 \
) \
ON CONFLICT (tenant_id, agent, id) DO UPDATE SET \
    title = EXCLUDED.title, \
    doc_code = EXCLUDED.doc_code, \
    services = EXCLUDED.services, \
    audience = EXCLUDED.audience, \
    processing = EXCLUDED.processing, \
    progress = EXCLUDED.progress, \
    error = EXCLUDED.error, \
    lifecycle = EXCLUDED.lifecycle, \
    version = EXCLUDED.version, \
    effective_from = EXCLUDED.effective_from, \
    effective_to = EXCLUDED.effective_to, \
    approved = EXCLUDED.approved, \
    approved_by = EXCLUDED.approved_by, \
    approved_at = EXCLUDED.approved_at, \
    chunk_count = EXCLUDED.chunk_count, \
    note = EXCLUDED.note, \
    markdown = EXCLUDED.markdown, \
    content_hash = EXCLUDED.content_hash, \
    supersedes = EXCLUDED.supersedes, \
    updated_at = now()";

const SQL_INSERT_CHUNK: &str = "\
INSERT INTO agent_rt.kb_chunk ( \
    tenant_id, agent, id, source_id, ordinal, path, body, chars, services, \
    kind, embed_text, embed_hash, terms, terms_len, term_counts \
) VALUES ( \
    $1, $2, $3, $4, $5, $6, $7, $8, $9, \
    $10, $11, $12, to_tsvector('simple', $13), $14, $15::jsonb \
)";

const SQL_DELETE_CHUNKS: &str = "\
DELETE FROM agent_rt.kb_chunk \
WHERE tenant_id = $1 AND agent = $2 AND source_id = $3";

const SQL_GET_SOURCE: &str = "\
SELECT id, title, doc_code, kind, format, size, services, audience, processing, progress, error, \
       lifecycle, version, effective_from, effective_to, approved, approved_by, approved_at, chunk_count, \
       note, markdown, content_hash, supersedes, created_by, created_at, updated_at \
FROM agent_rt.kb_source \
WHERE tenant_id = $1 AND agent = $2 AND id = $3";

const SQL_DELETE_SOURCE: &str = "\
DELETE FROM agent_rt.kb_source \
WHERE tenant_id = $1 AND agent = $2 AND id = $3";

const SQL_ALL_SOURCES: &str = "\
SELECT id, title, doc_code, kind, format, size, services, audience, processing, progress, error, \
       lifecycle, version, effective_from, effective_to, approved, approved_by, approved_at, chunk_count, \
       note, markdown, content_hash, supersedes, created_by, created_at, updated_at \
FROM agent_rt.kb_source \
WHERE tenant_id = $1 AND agent = $2 \
ORDER BY updated_at DESC";

const SQL_BY_CODE: &str = "\
SELECT id, title, doc_code, kind, format, size, services, audience, processing, progress, error, \
       lifecycle, version, effective_from, effective_to, approved, approved_by, approved_at, chunk_count, \
       note, markdown, content_hash, supersedes, created_by, created_at, updated_at \
FROM agent_rt.kb_source \
WHERE tenant_id = $1 AND agent = $2 AND doc_code = $3 AND lifecycle = 'active' \
ORDER BY created_at DESC \
LIMIT 1";

const SQL_BY_HASH: &str = "\
SELECT id, title, doc_code, kind, format, size, services, audience, processing, progress, error, \
       lifecycle, version, effective_from, effective_to, approved, approved_by, approved_at, chunk_count, \
       note, markdown, content_hash, supersedes, created_by, created_at, updated_at \
FROM agent_rt.kb_source \
WHERE tenant_id = $1 AND agent = $2 AND content_hash = $3 \
LIMIT 1";

const SQL_CHUNKS: &str = "\
SELECT c.id, c.source_id, c.ordinal, c.path, c.body, c.services, c.kind, c.embed_text, \
       (e.text_hash IS NOT NULL) AS embedded \
FROM agent_rt.kb_chunk c \
LEFT JOIN agent_rt.kb_embedding e \
  ON e.tenant_id = c.tenant_id AND e.agent = c.agent \
 AND e.space = $4 AND e.text_hash = c.embed_hash \
WHERE c.tenant_id = $1 AND c.agent = $2 AND c.source_id = $3 \
ORDER BY c.ordinal";

const SQL_UPDATE_CHUNK: &str = "\
UPDATE agent_rt.kb_chunk \
SET services = COALESCE($4::text[], services), \
    kind = COALESCE($5::text, kind) \
WHERE tenant_id = $1 AND agent = $2 AND id = $3";

const SQL_INSERT_EVENT: &str = "\
INSERT INTO agent_rt.kb_event (tenant_id, agent, id, source_id, at, kind, by_whom, note) \
VALUES ($1, $2, $3, $4, $5, $6, $7, $8)";

const SQL_EVENTS: &str = "\
SELECT id, source_id, at, kind, by_whom, note \
FROM agent_rt.kb_event \
WHERE tenant_id = $1 AND agent = $2 AND source_id = $3 \
ORDER BY at DESC \
LIMIT 200";

const SQL_UPSERT_SERVICE: &str = "\
INSERT INTO agent_rt.kb_service ( \
    tenant_id, agent, id, code, name, aliases, description, branches, enabled \
) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
ON CONFLICT (tenant_id, agent, id) DO UPDATE SET \
    code = EXCLUDED.code, \
    name = EXCLUDED.name, \
    aliases = EXCLUDED.aliases, \
    description = EXCLUDED.description, \
    branches = EXCLUDED.branches, \
    enabled = EXCLUDED.enabled";

const SQL_DELETE_SERVICE: &str = "\
DELETE FROM agent_rt.kb_service \
WHERE tenant_id = $1 AND agent = $2 AND id = $3";

const SQL_SERVICE_CHUNKS: &str = "\
SELECT code, count(*) \
FROM agent_rt.kb_chunk, unnest(services) AS code \
WHERE tenant_id = $1 AND agent = $2 \
GROUP BY code";

const SQL_GAPS: &str = "\
SELECT id, folded, question, count, channel, last_asked_at, state \
FROM agent_rt.kb_gap \
WHERE tenant_id = $1 AND agent = $2 AND state = $3 \
ORDER BY last_asked_at DESC \
LIMIT 500";

const SQL_SET_GAP: &str = "\
UPDATE agent_rt.kb_gap \
SET state = $4 \
WHERE tenant_id = $1 AND agent = $2 AND id = $3 \
RETURNING id, folded, question, count, channel, last_asked_at, state";

/// Computes BM25 indexed words & bigrams for a chunk (heading path repeated `HEADING_WEIGHT` times).
pub fn chunk_terms(chunk: &Chunk) -> Vec<String> {
    let mut parts = Vec::with_capacity(HEADING_WEIGHT + 1);
    for _ in 0..HEADING_WEIGHT {
        parts.push(chunk.path.as_str());
    }
    parts.push(chunk.body.as_str());
    terms(&parts.join("\n"), false)
}

/// Checks whether a `Source` satisfies a `SourceFilter`.
pub fn matches_filter(source: &Source, query: &SourceFilter) -> bool {
    let needle = fold(query.q.trim());
    if !needle.is_empty() {
        let hay = fold(&format!(
            "{} {}",
            source.title,
            source.doc_code.as_deref().unwrap_or("")
        ));
        if !hay.contains(&needle) {
            return false;
        }
    }
    if let Some(ref p) = query.processing {
        if &source.processing != p {
            return false;
        }
    }
    if let Some(ref a) = query.audience {
        if &source.audience != a {
            return false;
        }
    }
    if let Some(ref svc) = query.service {
        if !source.services.iter().any(|s| s == svc) {
            return false;
        }
    }
    if let Some(ref lc) = query.lifecycle {
        if &source.lifecycle != lc {
            return false;
        }
    }
    if let Some(app) = query.approved {
        if source.approved != app {
            return false;
        }
    }
    true
}

/// Admin SQL operations layered directly over `plugin_knowledge::PostgresKnowledgeStore`.
#[derive(Clone)]
pub struct AdminKnowledgeStore {
    base: Arc<PostgresKnowledgeStore>,
}

impl AdminKnowledgeStore {
    pub fn new(base: Arc<PostgresKnowledgeStore>) -> Self {
        Self { base }
    }

    pub fn base(&self) -> &PostgresKnowledgeStore {
        &self.base
    }

    fn pool(&self) -> &PgPool {
        self.base.pool()
    }

    fn tenant_id(&self) -> &str {
        self.base.tenant_id()
    }

    fn agent(&self) -> &str {
        self.base.agent()
    }

    pub async fn require_ready(&self) -> anyhow::Result<()> {
        self.base.require_ready().await
    }

    pub async fn services(&self) -> anyhow::Result<Vec<Service>> {
        self.base.services().await
    }

    pub async fn vector_counts(&self, space: &str) -> anyhow::Result<HashMap<String, i64>> {
        self.base.vector_counts(space).await
    }

    pub async fn clear_vectors(&self, space: &str) -> anyhow::Result<u64> {
        self.base.clear_vectors(space).await
    }

    pub async fn missing_count(&self, space: &str) -> anyhow::Result<i64> {
        self.base.missing_count(space).await
    }

    pub async fn add_source(&self, source: &Source, chunks: &[Chunk]) -> anyhow::Result<()> {
        let mut tx = self.pool().begin().await?;
        execute_upsert_source(&mut *tx, self.tenant_id(), self.agent(), source).await?;
        sqlx::query(SQL_DELETE_CHUNKS)
            .bind(self.tenant_id())
            .bind(self.agent())
            .bind(&source.id)
            .execute(&mut *tx)
            .await?;
        for chunk in chunks {
            execute_insert_chunk(&mut *tx, self.tenant_id(), self.agent(), chunk).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn get(&self, source_id: &str) -> anyhow::Result<Option<Source>> {
        let row = sqlx::query(SQL_GET_SOURCE)
            .bind(self.tenant_id())
            .bind(self.agent())
            .bind(source_id)
            .fetch_optional(self.pool())
            .await?;
        row.map(row_to_source).transpose()
    }

    pub async fn save(&self, source: &Source) -> anyhow::Result<()> {
        let mut tx = self.pool().begin().await?;
        execute_upsert_source(&mut *tx, self.tenant_id(), self.agent(), source).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn replace_chunks(&self, source_id: &str, chunks: &[Chunk]) -> anyhow::Result<()> {
        let mut tx = self.pool().begin().await?;
        sqlx::query(SQL_DELETE_CHUNKS)
            .bind(self.tenant_id())
            .bind(self.agent())
            .bind(source_id)
            .execute(&mut *tx)
            .await?;
        for chunk in chunks {
            execute_insert_chunk(&mut *tx, self.tenant_id(), self.agent(), chunk).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn delete(&self, source_id: &str) -> anyhow::Result<bool> {
        let res = sqlx::query(SQL_DELETE_SOURCE)
            .bind(self.tenant_id())
            .bind(self.agent())
            .bind(source_id)
            .execute(self.pool())
            .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn all_sources(&self) -> anyhow::Result<Vec<Source>> {
        let rows = sqlx::query(SQL_ALL_SOURCES)
            .bind(self.tenant_id())
            .bind(self.agent())
            .fetch_all(self.pool())
            .await?;
        rows.into_iter().map(row_to_source).collect()
    }

    pub async fn find(&self, query: &SourceFilter) -> anyhow::Result<(Vec<Source>, usize)> {
        let found: Vec<Source> = self
            .all_sources()
            .await?
            .into_iter()
            .filter(|s| matches_filter(s, query))
            .collect();
        let total = found.len();
        let start = query.page.saturating_sub(1).saturating_mul(query.page_size);
        let page_items = found
            .into_iter()
            .skip(start)
            .take(query.page_size)
            .collect();
        Ok((page_items, total))
    }

    pub async fn by_code(&self, doc_code: &str) -> anyhow::Result<Option<Source>> {
        let row = sqlx::query(SQL_BY_CODE)
            .bind(self.tenant_id())
            .bind(self.agent())
            .bind(doc_code)
            .fetch_optional(self.pool())
            .await?;
        row.map(row_to_source).transpose()
    }

    pub async fn by_hash(&self, content_hash: &str) -> anyhow::Result<Option<Source>> {
        let row = sqlx::query(SQL_BY_HASH)
            .bind(self.tenant_id())
            .bind(self.agent())
            .bind(content_hash)
            .fetch_optional(self.pool())
            .await?;
        row.map(row_to_source).transpose()
    }

    pub async fn chunks(
        &self,
        source_id: &str,
        q: &str,
        page: usize,
        page_size: usize,
        space: Option<&str>,
    ) -> anyhow::Result<(Vec<Chunk>, usize)> {
        let rows = sqlx::query(SQL_CHUNKS)
            .bind(self.tenant_id())
            .bind(self.agent())
            .bind(source_id)
            .bind(space.unwrap_or(""))
            .fetch_all(self.pool())
            .await?;

        let needle = fold(q.trim());
        let mut kept = Vec::with_capacity(rows.len());
        for row in rows {
            let chunk = row_to_chunk(&row)?;
            if needle.is_empty() || fold(&format!("{} {}", chunk.path, chunk.body)).contains(&needle)
            {
                kept.push(chunk);
            }
        }
        let total = kept.len();
        let start = page.saturating_sub(1).saturating_mul(page_size);
        let items = kept.into_iter().skip(start).take(page_size).collect();
        Ok((items, total))
    }

    pub async fn update_chunk(
        &self,
        chunk_id: &str,
        services: Option<&[String]>,
        kind: Option<&str>,
    ) -> anyhow::Result<bool> {
        let res = sqlx::query(SQL_UPDATE_CHUNK)
            .bind(self.tenant_id())
            .bind(self.agent())
            .bind(chunk_id)
            .bind(services)
            .bind(kind)
            .execute(self.pool())
            .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn add_event(&self, event: &Event) -> anyhow::Result<()> {
        sqlx::query(SQL_INSERT_EVENT)
            .bind(self.tenant_id())
            .bind(self.agent())
            .bind(&event.id)
            .bind(&event.source_id)
            .bind(event.at)
            .bind(&event.kind)
            .bind(&event.by)
            .bind(&event.note)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn events(&self, source_id: &str) -> anyhow::Result<Vec<Event>> {
        let rows = sqlx::query(SQL_EVENTS)
            .bind(self.tenant_id())
            .bind(self.agent())
            .bind(source_id)
            .fetch_all(self.pool())
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(Event {
                id: row.try_get("id")?,
                source_id: row.try_get("source_id")?,
                at: row.try_get("at")?,
                kind: row.try_get("kind")?,
                by: row.try_get("by_whom")?,
                note: row.try_get("note")?,
            });
        }
        Ok(out)
    }

    pub async fn save_service(&self, service: &Service) -> anyhow::Result<()> {
        sqlx::query(SQL_UPSERT_SERVICE)
            .bind(self.tenant_id())
            .bind(self.agent())
            .bind(&service.id)
            .bind(&service.code)
            .bind(&service.name)
            .bind(&service.aliases)
            .bind(&service.description)
            .bind(&service.branches)
            .bind(service.enabled)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn delete_service(&self, service_id: &str) -> anyhow::Result<bool> {
        let res = sqlx::query(SQL_DELETE_SERVICE)
            .bind(self.tenant_id())
            .bind(self.agent())
            .bind(service_id)
            .execute(self.pool())
            .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn service_chunks(&self) -> anyhow::Result<HashMap<String, i64>> {
        let rows = sqlx::query(SQL_SERVICE_CHUNKS)
            .bind(self.tenant_id())
            .bind(self.agent())
            .fetch_all(self.pool())
            .await?;
        let mut out = HashMap::with_capacity(rows.len());
        for row in rows {
            let code: String = row.try_get(0)?;
            let count: i64 = row.try_get(1)?;
            out.insert(code, count);
        }
        Ok(out)
    }

    pub async fn gaps(&self, state: &str) -> anyhow::Result<Vec<Gap>> {
        let rows = sqlx::query(SQL_GAPS)
            .bind(self.tenant_id())
            .bind(self.agent())
            .bind(state)
            .fetch_all(self.pool())
            .await?;
        rows.into_iter().map(row_to_gap).collect()
    }

    pub async fn set_gap(&self, gap_id: &str, state: &str) -> anyhow::Result<Option<Gap>> {
        let row = sqlx::query(SQL_SET_GAP)
            .bind(self.tenant_id())
            .bind(self.agent())
            .bind(gap_id)
            .bind(state)
            .fetch_optional(self.pool())
            .await?;
        row.map(row_to_gap).transpose()
    }
}

async fn execute_upsert_source<'e, E>(
    executor: E,
    tenant_id: &str,
    agent: &str,
    source: &Source,
) -> anyhow::Result<()>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let progress = json!({
        "chunks": source.chunks,
        "labelled": source.labelled,
        "embedded": source.embedded,
    });
    sqlx::query(SQL_UPSERT_SOURCE)
        .bind(tenant_id)
        .bind(agent)
        .bind(&source.id)
        .bind(&source.title)
        .bind(&source.doc_code)
        .bind(&source.kind)
        .bind(&source.format)
        .bind(source.size)
        .bind(&source.services)
        .bind(&source.audience)
        .bind(&source.processing)
        .bind(progress)
        .bind(&source.error)
        .bind(&source.lifecycle)
        .bind(&source.version)
        .bind(source.effective_from)
        .bind(source.effective_to)
        .bind(source.approved)
        .bind(&source.approved_by)
        .bind(source.approved_at)
        .bind(source.chunk_count)
        .bind(&source.note)
        .bind(&source.markdown)
        .bind(&source.content_hash)
        .bind(&source.supersedes)
        .bind(&source.created_by)
        .execute(executor)
        .await?;
    Ok(())
}

async fn execute_insert_chunk<'e, E>(
    executor: E,
    tenant_id: &str,
    agent: &str,
    chunk: &Chunk,
) -> anyhow::Result<()>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let indexed_words = chunk_terms(chunk);
    let terms_len = indexed_words.len() as i32;
    let mut counts: HashMap<&str, i64> = HashMap::new();
    for w in &indexed_words {
        *counts.entry(w.as_str()).or_insert(0) += 1;
    }
    let mut counts_map = Map::with_capacity(counts.len());
    for (k, v) in counts {
        counts_map.insert(k.to_string(), Value::from(v));
    }
    let terms_text = indexed_words.join(" ");
    let embed_hash = chunk.embed_hash();
    let chars = chunk.body.chars().count() as i32;

    sqlx::query(SQL_INSERT_CHUNK)
        .bind(tenant_id)
        .bind(agent)
        .bind(&chunk.id)
        .bind(&chunk.source_id)
        .bind(chunk.ordinal)
        .bind(&chunk.path)
        .bind(&chunk.body)
        .bind(chars)
        .bind(&chunk.services)
        .bind(&chunk.kind)
        .bind(&chunk.embed_text)
        .bind(&embed_hash)
        .bind(&terms_text)
        .bind(terms_len)
        .bind(Value::Object(counts_map))
        .execute(executor)
        .await?;
    Ok(())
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

fn row_to_gap(row: sqlx::postgres::PgRow) -> anyhow::Result<Gap> {
    Ok(Gap {
        id: row.try_get("id")?,
        folded: row.try_get("folded")?,
        question: row.try_get("question")?,
        count: row.try_get("count")?,
        channel: row.try_get("channel")?,
        last_asked_at: row.try_get("last_asked_at")?,
        state: row.try_get("state")?,
    })
}
