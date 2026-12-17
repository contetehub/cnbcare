//! Staff guide ("Hướng dẫn") DTOs served from the knowledge base.
//!
//! Mirror 1:1 of `pema_contracts.guide`.

use serde::{Deserialize, Serialize};

use crate::common::VnDatetime;
use crate::knowledge::KbSourceStatus;

/// Tag that marks a knowledge-base source as a staff guide article.
pub const GUIDE_TAG: &str = "guide";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuideArticleSummary {
    pub id: String,
    pub title: String,
    pub topic: String,
    pub tags: Vec<String>,
    pub summary: String,
    pub status: KbSourceStatus,
    #[serde(with = "crate::common::vn_datetime")]
    pub updated_at: VnDatetime,
}

/// Full guide article (flat JSON extension of [`GuideArticleSummary`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuideArticle {
    pub id: String,
    pub title: String,
    pub topic: String,
    pub tags: Vec<String>,
    pub summary: String,
    pub status: KbSourceStatus,
    #[serde(with = "crate::common::vn_datetime")]
    pub updated_at: VnDatetime,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuideTagsUpdate {
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuideAskRequest {
    pub question: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuideAskHit {
    pub article_id: String,
    pub article_title: String,
    pub heading: String,
    pub passage: String,
    pub score: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuideAskResponse {
    pub hits: Vec<GuideAskHit>,
}
