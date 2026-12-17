//! Knowledge-base contract DTOs (`agent.kb_document`, `agent.kb_chunk`).
//!
//! Mirror 1:1 of `pema_contracts.knowledge`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::common::VnDatetime;

pub const KB_EMBEDDING_DIMENSIONS: usize = 1024;

/// Status values kept verbatim in Vietnamese to match stored DB rows and UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KbSourceStatus {
    #[serde(rename = "cho_xu_ly")]
    Pending,
    #[serde(rename = "dang_xu_ly")]
    Processing,
    #[serde(rename = "san_sang")]
    Ready,
    #[serde(rename = "hong")]
    Failed,
}

impl KbSourceStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "cho_xu_ly",
            Self::Processing => "dang_xu_ly",
            Self::Ready => "san_sang",
            Self::Failed => "hong",
        }
    }
}

impl fmt::Display for KbSourceStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for KbSourceStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "cho_xu_ly" => Ok(Self::Pending),
            "dang_xu_ly" => Ok(Self::Processing),
            "san_sang" => Ok(Self::Ready),
            "hong" => Ok(Self::Failed),
            other => Err(format!("unknown kb source status: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KbSourceKind {
    File,
    Text,
}

impl KbSourceKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Text => "text",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KbSource {
    pub id: String,
    pub name: String,
    pub kind: KbSourceKind,
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub raw_text: String,
    pub status: KbSourceStatus,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub chunk_count: i32,
    #[serde(default)]
    pub byte_size: i64,
    #[serde(default)]
    pub attempts: i32,
    #[serde(default)]
    pub approved_by_clinical_owner: bool,
    #[serde(default)]
    pub agent_count: i32,
    #[serde(with = "crate::common::vn_datetime")]
    pub created_at: VnDatetime,
    #[serde(with = "crate::common::vn_datetime")]
    pub updated_at: VnDatetime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KbChunk {
    pub order: i32,
    #[serde(default)]
    pub title: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KbHit {
    pub source_id: String,
    pub source_name: String,
    pub title: String,
    pub content: String,
    pub score: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KbTextSourceCreate {
    pub name: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KbApprove {
    pub approved: bool,
}
