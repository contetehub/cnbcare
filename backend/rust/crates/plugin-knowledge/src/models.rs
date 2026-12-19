//! Data models for the knowledge store retrieval, search, embedding, and gap tracking.

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::text::text_hash;

pub fn new_id(prefix: &str) -> String {
    let raw = Uuid::new_v4().simple().to_string();
    format!("{prefix}-{}", &raw[..12])
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Source {
    pub id: String,
    pub title: String,
    pub doc_code: Option<String>,
    pub kind: String,
    pub format: String,
    pub size: i32,
    pub audience: String,
    pub lifecycle: String,
    pub content_hash: String,
    pub created_by: String,
    pub markdown: String,
    pub services: Vec<String>,
    pub processing: String,
    pub chunks: i32,
    pub labelled: i32,
    pub embedded: i32,
    pub error: Option<String>,
    pub version: Option<String>,
    pub effective_from: Option<NaiveDate>,
    pub effective_to: Option<NaiveDate>,
    pub approved: bool,
    pub approved_by: Option<String>,
    pub approved_at: Option<DateTime<Utc>>,
    pub chunk_count: i32,
    pub note: String,
    pub supersedes: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chunk {
    pub id: String,
    pub source_id: String,
    pub ordinal: i32,
    pub path: String,
    pub body: String,
    pub services: Vec<String>,
    pub kind: String,
    pub embedded: bool,
    pub embed_text: String,
}

impl Chunk {
    pub fn embed_hash(&self) -> String {
        if self.embed_text.is_empty() {
            String::new()
        } else {
            text_hash(&self.embed_text)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hit {
    pub chunk: Chunk,
    pub source_title: String,
    pub doc_code: Option<String>,
    pub score: f64,
}

impl Hit {
    pub fn with_score(&self, score: f64) -> Self {
        let mut cloned = self.clone();
        cloned.score = score;
        cloned
    }

    pub fn with_chunk(&self, chunk: Chunk) -> Self {
        let mut cloned = self.clone();
        cloned.chunk = chunk;
        cloned
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Service {
    pub id: String,
    pub code: String,
    pub name: String,
    pub aliases: Vec<String>,
    pub description: String,
    pub branches: Vec<String>,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gap {
    pub id: String,
    pub folded: String,
    pub question: String,
    pub count: i32,
    pub channel: String,
    pub last_asked_at: DateTime<Utc>,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogEntry {
    pub code: String,
    pub title: String,
    #[serde(default)]
    pub audience: String,
}

fn default_channel() -> String {
    "patient".to_string()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchDebugRequest {
    pub question: String,
    #[serde(default = "default_channel")]
    pub channel: String,
    pub as_of: NaiveDate,
}
