//! Channel message shapes (`InboundMessage`, `OutboundMessage`, `ObservedMessage`) and `split_reply`.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Metadata key (`"1"`) of a message the agent initiates on its own.
pub const PROACTIVE: &str = "proactive";

/// Metadata key (`"1"`) of an inbound message whose reply is reported to listening plugins.
pub const OBSERVE: &str = "observe";

fn default_one() -> usize {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboundMessage {
    pub channel: String,
    pub conversation_id: String,
    pub user_id: String,
    pub message_id: String,
    pub text: String,
    #[serde(default)]
    pub metadata: HashMap<String, String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelCapabilities {
    #[serde(default)]
    pub max_text_chars: Option<usize>,
    #[serde(default)]
    pub markdown: bool,
    #[serde(default)]
    pub streaming: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboundMessage {
    pub conversation_id: String,
    pub text: String,
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub reply_to: Option<String>,
    #[serde(default = "default_one")]
    pub part: usize,
    #[serde(default = "default_one")]
    pub parts: usize,
    #[serde(default)]
    pub metadata: HashMap<String, String>,
}

#[derive(Debug, Clone, Error)]
#[error("{message}")]
pub struct ChannelSendError {
    pub message: String,
    pub retryable: bool,
    pub retry_after_s: Option<f64>,
}

impl ChannelSendError {
    pub fn new(message: impl Into<String>, retryable: bool, retry_after_s: Option<f64>) -> Self {
        Self {
            message: message.into(),
            retryable,
            retry_after_s,
        }
    }

    pub fn retryable(message: impl Into<String>, retry_after_s: Option<f64>) -> Self {
        Self {
            message: message.into(),
            retryable: true,
            retry_after_s,
        }
    }

    pub fn permanent(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: false,
            retry_after_s: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Inbound,
    Own,
    Agent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedMessage {
    pub channel: String,
    pub conversation_id: String,
    pub sender_id: String,
    pub message_id: String,
    pub text: String,
    pub origin: Origin,
    #[serde(default)]
    pub is_group: bool,
    #[serde(default)]
    pub sender_name: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub answered: bool,
    #[serde(default = "Utc::now")]
    pub at: DateTime<Utc>,
    #[serde(default)]
    pub metadata: HashMap<String, String>,
}

/// Splits a reply into pieces of at most `max_chars` Unicode characters, cutting at a paragraph
/// (`"\n\n"`), a line (`"\n"`), or a space (`" "`) when one is within the second half of the window.
pub fn split_reply(text: &str, max_chars: Option<usize>) -> Vec<String> {
    let mut rest = text.trim();
    if rest.is_empty() {
        return Vec::new();
    }
    let Some(limit) = max_chars else {
        return vec![rest.to_string()];
    };
    if limit == 0 {
        return Vec::new();
    }
    if rest.chars().count() <= limit {
        return vec![rest.to_string()];
    }

    let mut parts = Vec::new();
    while rest.chars().count() > limit {
        let byte_limit = rest
            .char_indices()
            .nth(limit)
            .map(|(idx, _)| idx)
            .unwrap_or(rest.len());
        let window_end = rest
            .char_indices()
            .nth(limit + 1)
            .map(|(idx, _)| idx)
            .unwrap_or(rest.len());
        let window = &rest[..window_end];

        let cut_cand = ["\n\n", "\n", " "]
            .iter()
            .filter_map(|sep| window.rfind(sep))
            .max();
        let half_bytes = rest
            .char_indices()
            .nth(limit / 2)
            .map(|(idx, _)| idx)
            .unwrap_or(0);

        let cut = match cut_cand {
            Some(pos) if pos >= half_bytes && pos > 0 => pos,
            _ => byte_limit,
        };

        let head = rest[..cut].trim_end();
        if !head.is_empty() {
            parts.push(head.to_string());
        }
        rest = rest[cut..].trim_start();
    }
    if !rest.is_empty() {
        parts.push(rest.to_string());
    }
    parts
}
