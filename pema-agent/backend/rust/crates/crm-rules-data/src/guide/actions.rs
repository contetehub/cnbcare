//! Staff guide ("Hướng dẫn") and "Hỏi Pema" actions over `clinic.guide_article`.
//!
//! Ported 1:1 from `pema/clinic/actions/guide.py`.
//! Everybody with `kb.read` reads/searches; `kb.manage` updates tags or saves articles.
//! External agents never see these articles (`.claude/rules/agent-crm-boundary.md`, L2).

use std::collections::HashSet;
use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgPool, Row};

use crm_contracts::common::to_vn;
use crm_contracts::guide::{
    GuideArticle, GuideArticleSummary, GuideAskHit, GuideAskResponse, GuideTagsUpdate, GUIDE_TAG,
};
use crm_contracts::knowledge::KbSourceStatus;
use crm_contracts::{require, ActionContext, DomainError, DomainResult, JsonObject, Permission};

use crate::audit::{db_error, record_tx};
use crate::guide::guide_text::{
    question_words, rank, split_passages, summary_of, take_chars, Passage, PASSAGE_MAX,
};

/// Maximum number of articles loaded in one list/ask query.
pub const LIST_LIMIT: i64 = 200;
/// Number of leading characters read for summaries in `list_articles`.
pub const HEAD_CHARS: i32 = 6_000;
/// Maximum Markdown body length allowed by `clinic.guide_article` check constraint.
pub const BODY_MAX: i32 = 200_000;
/// Number of leading characters read per article during `ask_guide`.
pub const ASK_BODY_CHARS: i32 = 60_000;
/// Maximum number of hits returned by `ask_guide`.
pub const ASK_HITS: usize = 5;

const NOT_FOUND_GUIDE_MESSAGE: &str = "Không tìm thấy dữ liệu trong phòng khám này. (bài hướng dẫn)";
const MAX_TAGS_MESSAGE: &str = "Tối đa 10 nhãn cho một bài.";

static ARTICLE_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,79}$").expect("valid article id regex"));

#[derive(Debug)]
struct GuideRow {
    id: String,
    title: String,
    tags: Vec<String>,
    updated_at: DateTime<Utc>,
    body: String,
}

impl<'r> FromRow<'r, PgRow> for GuideRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            title: row.try_get("title")?,
            tags: row.try_get("tags")?,
            updated_at: row.try_get("updated_at")?,
            body: row.try_get("body")?,
        })
    }
}

fn topic_from_tags(tags: &[String]) -> String {
    tags.iter()
        .find(|t| t.as_str() != GUIDE_TAG)
        .cloned()
        .unwrap_or_default()
}

fn row_to_summary(row: &GuideRow) -> GuideArticleSummary {
    GuideArticleSummary {
        id: row.id.clone(),
        title: row.title.clone(),
        topic: topic_from_tags(&row.tags),
        tags: row.tags.clone(),
        summary: summary_of(&row.body),
        status: KbSourceStatus::Ready,
        updated_at: to_vn(row.updated_at),
    }
}

fn row_to_article(row: GuideRow) -> GuideArticle {
    let summary = row_to_summary(&row);
    GuideArticle {
        id: summary.id,
        title: summary.title,
        topic: summary.topic,
        tags: summary.tags,
        summary: summary.summary,
        status: summary.status,
        updated_at: summary.updated_at,
        body: row.body,
    }
}

async fn fetch_articles(pool: &PgPool, ctx: &ActionContext, head: i32) -> DomainResult<Vec<GuideRow>> {
    sqlx::query_as(
        "SELECT id, title, tags, updated_at, left(body, $2) AS body \
         FROM clinic.guide_article \
         WHERE clinic_id = $1 AND tags @> ARRAY['guide']::text[] \
         ORDER BY title, id LIMIT $3",
    )
    .bind(ctx.clinic_id)
    .bind(head)
    .bind(LIST_LIMIT)
    .fetch_all(pool)
    .await
    .map_err(db_error)
}

/// List all staff guide articles (tagged `guide`) with plain-text summaries (`Permission::KbRead`).
pub async fn list_articles(
    pool: &PgPool,
    ctx: &ActionContext,
) -> DomainResult<Vec<GuideArticleSummary>> {
    require(ctx, Permission::KbRead)?;
    let rows = fetch_articles(pool, ctx, HEAD_CHARS).await?;
    Ok(rows.iter().map(row_to_summary).collect())
}

/// Fetch one guide article including its full Markdown body (`Permission::KbRead`).
pub async fn get_article(
    pool: &PgPool,
    ctx: &ActionContext,
    article_id: &str,
) -> DomainResult<GuideArticle> {
    require(ctx, Permission::KbRead)?;
    let row: Option<GuideRow> = sqlx::query_as(
        "SELECT id, title, tags, updated_at, left(body, $3) AS body \
         FROM clinic.guide_article \
         WHERE clinic_id = $1 AND id = $2 AND tags @> ARRAY['guide']::text[]",
    )
    .bind(ctx.clinic_id)
    .bind(article_id)
    .bind(BODY_MAX)
    .fetch_optional(pool)
    .await
    .map_err(db_error)?;

    match row {
        Some(r) => Ok(row_to_article(r)),
        None => Err(DomainError::not_found(NOT_FOUND_GUIDE_MESSAGE)),
    }
}

/// Trim, deduplicate (order preserved), and canonicalize any case variant of `"guide"`.
pub fn normalized_tags(tags: &[String]) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for tag in tags {
        let trimmed = tag.trim();
        if trimmed.is_empty() {
            continue;
        }
        let canonical = if trimmed.eq_ignore_ascii_case(GUIDE_TAG) {
            GUIDE_TAG.to_string()
        } else {
            trimmed.to_string()
        };
        if seen.insert(canonical.clone()) {
            out.push(canonical);
        }
    }
    out
}

/// Replace the tags of an article (`guide` among them shows it; removing it hides it).
/// Requires `Permission::KbManage` and writes an audit row (`guide.tags`).
pub async fn set_tags(
    pool: &PgPool,
    ctx: &ActionContext,
    article_id: &str,
    payload: &GuideTagsUpdate,
) -> DomainResult<GuideArticleSummary> {
    require(ctx, Permission::KbManage)?;
    let tags = normalized_tags(&payload.tags);
    if tags.len() > 10 {
        return Err(DomainError::validation_failed(MAX_TAGS_MESSAGE));
    }

    let mut tx = pool.begin().await.map_err(db_error)?;
    let row: Option<GuideRow> = sqlx::query_as(
        "UPDATE clinic.guide_article SET tags = $3 \
         WHERE clinic_id = $1 AND id = $2 \
         RETURNING id, title, tags, updated_at, left(body, $4) AS body",
    )
    .bind(ctx.clinic_id)
    .bind(article_id)
    .bind(&tags)
    .bind(HEAD_CHARS)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;

    let Some(row) = row else {
        return Err(DomainError::not_found(NOT_FOUND_GUIDE_MESSAGE));
    };

    let mut details = JsonObject::new();
    details.insert("tags".to_string(), json!(tags));
    record_tx(
        &mut tx,
        ctx,
        "guide.tags",
        "guide_article",
        Some(article_id),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(db_error)?;
    Ok(row_to_summary(&row))
}

/// Create or update a guide article (`clinic.guide_article`) with `Permission::KbManage` and audit.
pub async fn save_article(
    pool: &PgPool,
    ctx: &ActionContext,
    article_id: &str,
    title: &str,
    body: &str,
    tags: &[String],
) -> DomainResult<GuideArticle> {
    require(ctx, Permission::KbManage)?;
    let id_clean = article_id.trim();
    if !ARTICLE_ID_RE.is_match(id_clean) {
        return Err(DomainError::validation_failed(
            "Mã bài hướng dẫn chỉ gồm chữ thường, số và dấu gạch ngang (tối đa 80 ký tự).",
        ));
    }
    let title_clean = title.trim();
    let title_len = title_clean.chars().count();
    if title_len == 0 || title_len > 200 {
        return Err(DomainError::validation_failed(
            "Tiêu đề bài hướng dẫn phải từ 1 đến 200 ký tự.",
        ));
    }
    let body_len = body.chars().count();
    if body_len == 0 || body_len > BODY_MAX as usize {
        return Err(DomainError::validation_failed(
            "Nội dung bài hướng dẫn phải từ 1 đến 200.000 ký tự.",
        ));
    }
    let norm_tags = normalized_tags(tags);
    if norm_tags.len() > 10 {
        return Err(DomainError::validation_failed(MAX_TAGS_MESSAGE));
    }

    let mut tx = pool.begin().await.map_err(db_error)?;
    let row: GuideRow = sqlx::query_as(
        "INSERT INTO clinic.guide_article (clinic_id, id, title, body, tags) \
         VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (clinic_id, id) DO UPDATE \
         SET title = EXCLUDED.title, body = EXCLUDED.body, tags = EXCLUDED.tags \
         RETURNING id, title, tags, updated_at, left(body, $6) AS body",
    )
    .bind(ctx.clinic_id)
    .bind(id_clean)
    .bind(title_clean)
    .bind(body)
    .bind(&norm_tags)
    .bind(BODY_MAX)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;

    let mut details = JsonObject::new();
    details.insert("tags".to_string(), json!(norm_tags));
    details.insert("body_chars".to_string(), Value::from(body_len as u64));
    record_tx(
        &mut tx,
        ctx,
        "guide.save",
        "guide_article",
        Some(id_clean),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(db_error)?;
    Ok(row_to_article(row))
}

/// Return top passages of the staff guide that answer `question` (pure BM25 retrieval; no LLM).
pub async fn ask(
    pool: &PgPool,
    ctx: &ActionContext,
    question: &str,
) -> DomainResult<GuideAskResponse> {
    require(ctx, Permission::KbRead)?;
    let words = question_words(question);
    if words.is_empty() {
        return Ok(GuideAskResponse { hits: Vec::new() });
    }

    let mut flat: Vec<(String, String, Passage)> = Vec::new();
    for row in fetch_articles(pool, ctx, ASK_BODY_CHARS).await? {
        for passage in split_passages(&row.body) {
            flat.push((row.id.clone(), row.title.clone(), passage));
        }
    }

    let documents: Vec<String> = flat
        .iter()
        .map(|(_, _, p)| format!("{} {}", p.heading, p.text))
        .collect();
    let titles: Vec<String> = flat
        .iter()
        .map(|(_, title, p)| format!("{} {}", title, p.heading))
        .collect();

    let ranked = rank(&words, &documents, Some(&titles));
    let mut hits = Vec::with_capacity(ASK_HITS);
    let mut taken: HashSet<(String, String)> = HashSet::new();

    for scored in ranked {
        let (article_id, title, passage) = &flat[scored.index];
        let key = (article_id.clone(), passage.heading.clone());
        if !taken.insert(key) {
            continue;
        }
        hits.push(GuideAskHit {
            article_id: article_id.clone(),
            article_title: title.clone(),
            heading: passage.heading.clone(),
            passage: take_chars(&passage.text, PASSAGE_MAX),
            score: (scored.score * 10_000.0).round() / 10_000.0,
        });
        if hits.len() == ASK_HITS {
            break;
        }
    }

    Ok(GuideAskResponse { hits })
}

/// Alias of [`ask`] matching the `ask_guide` naming convention.
pub async fn ask_guide(
    pool: &PgPool,
    ctx: &ActionContext,
    question: &str,
) -> DomainResult<GuideAskResponse> {
    ask(pool, ctx, question).await
}
