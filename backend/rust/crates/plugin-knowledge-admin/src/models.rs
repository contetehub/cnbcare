//! Admin/ingest models, request DTOs, validation helpers, and JSON response views
//! for the `knowledge` plugin.

use chrono::{DateTime, NaiveDate, Utc};
use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};

use plugin_knowledge::{Chunk, Gap, Service, Source};

pub const VALID_PROCESSINGS: &[&str] = &["queued", "processing", "ready", "error"];
pub const VALID_LIFECYCLES: &[&str] = &["active", "draft", "superseded", "expired", "adversarial"];
pub const VALID_GAP_STATES: &[&str] = &["open", "ignored", "answered"];
pub const VALID_BULK_ACTIONS: &[&str] = &["approve", "unapprove", "reindex", "delete"];
pub const VALID_ON_SAME_CODE: &[&str] = &["version", "skip"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub id: String,
    pub source_id: String,
    pub at: DateTime<Utc>,
    pub kind: String,
    pub by: String,
    pub note: String,
}

#[derive(Debug, Clone)]
pub struct SourceFilter {
    pub q: String,
    pub processing: Option<String>,
    pub service: Option<String>,
    pub lifecycle: Option<String>,
    pub approved: Option<bool>,
    pub page: usize,
    pub page_size: usize,
}

impl Default for SourceFilter {
    fn default() -> Self {
        Self {
            q: String::new(),
            processing: None,
            service: None,
            lifecycle: None,
            approved: None,
            page: 1,
            page_size: 30,
        }
    }
}

// ============================================================================
// JSON Response Views
// ============================================================================

pub fn source_shown(source: &Source) -> Value {
    json!({
        "id": source.id,
        "title": source.title,
        "doc_code": source.doc_code,
        "kind": source.kind,
        "format": source.format,
        "size": source.size,
        "lifecycle": source.lifecycle,
        "created_by": source.created_by,
        "services": source.services,
        "processing": source.processing,
        "progress": {
            "chunks": source.chunks,
            "labelled": source.labelled,
            "embedded": source.embedded,
        },
        "error": source.error,
        "version": source.version,
        "effective_from": source.effective_from.map(|d| d.format("%Y-%m-%d").to_string()),
        "effective_to": source.effective_to.map(|d| d.format("%Y-%m-%d").to_string()),
        "approved": source.approved,
        "approved_by": source.approved_by,
        "approved_at": source.approved_at.map(|dt| dt.to_rfc3339()),
        "chunk_count": source.chunk_count,
        "note": source.note,
        "created_at": source.created_at.map(|dt| dt.to_rfc3339()),
        "updated_at": source.updated_at.map(|dt| dt.to_rfc3339()),
    })
}

pub fn chunk_shown(chunk: &Chunk) -> Value {
    json!({
        "id": chunk.id,
        "ordinal": chunk.ordinal,
        "path": chunk.path,
        "text": chunk.body,
        "chars": chunk.body.chars().count(),
        "services": chunk.services,
        "kind": chunk.kind,
        "embedded": chunk.embedded,
    })
}

pub fn event_shown(event: &Event) -> Value {
    json!({
        "id": event.id,
        "at": event.at.to_rfc3339(),
        "kind": event.kind,
        "by": event.by,
        "note": event.note,
    })
}

pub fn service_shown(service: &Service, chunk_count: i64) -> Value {
    json!({
        "id": service.id,
        "code": service.code,
        "name": service.name,
        "aliases": service.aliases,
        "description": service.description,
        "branches": service.branches,
        "enabled": service.enabled,
        "chunk_count": chunk_count,
    })
}

pub fn gap_shown(gap: &Gap) -> Value {
    json!({
        "id": gap.id,
        "question": gap.question,
        "count": gap.count,
        "channel": gap.channel,
        "last_asked_at": gap.last_asked_at.to_rfc3339(),
        "state": gap.state,
    })
}

// ============================================================================
// Request Bodies (strict `deny_unknown_fields`)
// ============================================================================

fn default_true() -> bool {
    true
}

fn default_lifecycle() -> String {
    "active".to_string()
}

fn default_on_same_code() -> String {
    "version".to_string()
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewInput {
    pub key: String,
    pub name: String,
    pub kind: String,
    pub size: i32,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub base64: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewBody {
    pub inputs: Vec<PreviewInput>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmItem {
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub doc_code: Option<String>,
    // Silently accept and discard legacy `audience` field so old callers don't get 422.
    #[serde(default, rename = "audience")]
    pub _ignored_audience: Option<IgnoredAny>,
    #[serde(default = "default_true")]
    pub approved: bool,
    #[serde(default)]
    pub services: Vec<String>,
    #[serde(default = "default_lifecycle")]
    pub lifecycle: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub effective_from: Option<NaiveDate>,
    #[serde(default)]
    pub effective_to: Option<NaiveDate>,
    #[serde(default)]
    pub supersedes: Option<String>,
    #[serde(default)]
    pub note: String,
    #[serde(default = "default_on_same_code")]
    pub on_same_code: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmBody {
    pub preview_id: String,
    pub items: Vec<ConfirmItem>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourcePatch {
    #[serde(default)]
    pub title: Option<String>,
    // Silently accept and discard legacy `audience` field so old callers don't get 422.
    #[serde(default, rename = "audience")]
    pub _ignored_audience: Option<IgnoredAny>,
    #[serde(default)]
    pub services: Option<Vec<String>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub effective_from: Option<Option<NaiveDate>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub effective_to: Option<Option<NaiveDate>>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BulkBody {
    pub ids: Vec<String>,
    pub action: String,
    // Silently accept and discard legacy `audience` field so old callers don't get 422.
    #[serde(default, rename = "audience")]
    pub _ignored_audience: Option<IgnoredAny>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StructureBody {
    pub markdown: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SplitBody {
    pub sections: Vec<usize>,
    pub title: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChunkPatch {
    #[serde(default)]
    pub services: Option<Vec<String>>,
    #[serde(default)]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceBody {
    pub code: String,
    pub name: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub branches: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServicePatch {
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub aliases: Option<Vec<String>>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub branches: Option<Vec<String>>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportBody {
    pub text: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GapPatch {
    pub state: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreBody {
    pub event: String,
}
