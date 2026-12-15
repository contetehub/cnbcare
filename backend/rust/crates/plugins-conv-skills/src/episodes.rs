//! Cutting kept conversations into episodes: what a customer asked and how the staff reacted.
//!
//! 1:1 port of `plugins/conversations/episodes.py`.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use core_context::guards::{scan_for_threats, ThreatScope};

use crate::models::{sha1_hex, ConvMessage, ConvRole};
use crate::redact::mask;
use crate::words::meaningful;

/// A pause this long ends an episode (seconds).
pub const GAP_S: f64 = 1800.0;
pub const MAX_MESSAGES: usize = 12;
pub const MAX_CHARS: usize = 2500;
pub const MIN_ASK_WORDS: usize = 3;
pub const MIN_REACTION_CHARS: usize = 12;
pub const FINGERPRINT_WORDS: usize = 25;

/// An episode as cut, before it is stored.
#[derive(Debug, Clone)]
pub struct Draft {
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub first_seq: i64,
    pub last_seq: i64,
    /// `("customer" | "staff", text)` lines in order, neighbours of one role joined.
    pub transcript: Vec<(String, String)>,
    /// What the customer said, joined: the text a search is matched against.
    pub ask: String,
    pub fingerprint: String,
}

impl Draft {
    pub fn reaction(&self) -> String {
        self.transcript
            .iter()
            .filter(|(role, _)| role == "staff")
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// The episodes of one conversation's messages (any order); the ones worth keeping.
pub fn cut(messages: &[ConvMessage], gap_s: f64) -> Vec<Draft> {
    let mut ordered: Vec<&ConvMessage> = messages
        .iter()
        .filter(|m| m.role != ConvRole::Agent)
        .collect();
    ordered.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.seq.cmp(&b.seq)));

    let mut drafts = Vec::new();
    for segment in segments(&ordered, gap_s) {
        for chunk in chunks(&segment) {
            if let Some(d) = build_draft(&chunk) {
                drafts.push(d);
            }
        }
    }
    drafts
}

fn segments<'a>(ordered: &[&'a ConvMessage], gap_s: f64) -> Vec<Vec<&'a ConvMessage>> {
    let mut out: Vec<Vec<&'a ConvMessage>> = Vec::new();
    for &msg in ordered {
        let same_segment = out.last().and_then(|seg| seg.last()).is_some_and(|prev| {
            let delta = msg.at - prev.at;
            let secs = (delta.num_microseconds().unwrap_or(i64::MAX) as f64) / 1_000_000.0;
            secs <= gap_s
        });
        if same_segment {
            if let Some(last) = out.last_mut() {
                last.push(msg);
            }
        } else {
            out.push(vec![msg]);
        }
    }
    out
}

fn chunks<'a>(segment: &[&'a ConvMessage]) -> Vec<Vec<&'a ConvMessage>> {
    let Some(first) = segment.iter().position(|m| m.role == ConvRole::Customer) else {
        return Vec::new();
    };
    let mut out: Vec<Vec<&'a ConvMessage>> = vec![Vec::new()];
    let mut size: usize = 0;

    for (offset, &msg) in segment[first..].iter().enumerate() {
        let index = first + offset;
        let previous = if index > first {
            Some(segment[index - 1])
        } else {
            None
        };
        let too_long = out.last().is_some_and(|c| c.len() >= MAX_MESSAGES) || size >= MAX_CHARS;
        if too_long
            && msg.role == ConvRole::Customer
            && previous.is_some_and(|p| p.role == ConvRole::Staff)
        {
            out.push(Vec::new());
            size = 0;
        }
        if let Some(last) = out.last_mut() {
            last.push(msg);
        }
        size += msg.text.chars().count();
    }
    out
}

fn build_draft(chunk: &[&ConvMessage]) -> Option<Draft> {
    if chunk.is_empty() {
        return None;
    }

    let names: Vec<String> = chunk
        .iter()
        .filter(|m| !m.sender_name.is_empty())
        .map(|m| m.sender_name.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    let mut lines: Vec<(ConvRole, String)> = Vec::new();
    for msg in chunk {
        let masked = mask(msg.text.trim(), &names);
        if let Some(last) = lines.last_mut() {
            if last.0 == msg.role {
                last.1.push(' ');
                last.1.push_str(&masked);
                continue;
            }
        }
        lines.push((msg.role, masked));
    }

    let ask = lines
        .iter()
        .filter(|(role, _)| *role == ConvRole::Customer)
        .map(|(_, t)| t.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let reaction = lines
        .iter()
        .filter(|(role, _)| *role == ConvRole::Staff)
        .map(|(_, t)| t.as_str())
        .collect::<Vec<_>>()
        .join(" ");

    if meaningful(&ask).len() < MIN_ASK_WORDS || reaction.chars().count() < MIN_REACTION_CHARS {
        return None;
    }

    let combined = format!("{ask}\n{reaction}");
    if !scan_for_threats(&combined, ThreatScope::Strict).is_empty() {
        return None;
    }

    let first_seq = chunk.iter().map(|m| m.seq).min()?;
    let last_seq = chunk.iter().map(|m| m.seq).max()?;
    let started_at = chunk[0].at;
    let ended_at = chunk[chunk.len() - 1].at;

    let transcript: Vec<(String, String)> = lines
        .into_iter()
        .map(|(role, text)| (role.as_str().to_string(), text))
        .collect();
    let fingerprint = fingerprint_of(&ask);

    Some(Draft {
        started_at,
        ended_at,
        first_seq,
        last_seq,
        transcript,
        ask,
        fingerprint,
    })
}

/// The same question asked again in the same words has the same fingerprint
/// (case, marks and punctuation do not count).
pub fn fingerprint_of(ask: &str) -> String {
    let words = meaningful(ask);
    let slice_len = words.len().min(FINGERPRINT_WORDS);
    let base = words[..slice_len].join(" ");
    let digest = sha1_hex(base.as_bytes());
    digest[..16].to_string()
}
