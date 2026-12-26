//! What the scenario store keeps and what a search gives back.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::models::sha1_hex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Channel,
    Plugin,
    Agent,
}

impl Default for Scope {
    fn default() -> Self {
        Self::Plugin
    }
}

impl Scope {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Channel => "channel",
            Self::Plugin => "plugin",
            Self::Agent => "agent",
        }
    }
}

pub const SCOPES: &[&str] = &["channel", "plugin", "agent"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HitHow {
    Meaning,
    Words,
}

impl HitHow {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Meaning => "meaning",
            Self::Words => "words",
        }
    }
}

/// The same stretch of the same chat always has the same id, so cutting it again changes nothing.
pub fn episode_id(conversation_id: &str, first_seq: i64) -> String {
    let input = format!("{conversation_id}\n{first_seq}");
    let digest = sha1_hex(input.as_bytes());
    format!("ep-{}", &digest[..20])
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Episode {
    pub id: String,
    pub channel: String,
    pub plugin: String,
    pub conversation_id: String,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub first_seq: i64,
    pub last_seq: i64,
    pub ask: String,
    pub transcript: Vec<(String, String)>,
    pub fingerprint: String,
    pub repeats: i32,
    pub enabled: bool,
    pub updated_at: DateTime<Utc>,
}

impl Episode {
    pub fn shown(&self) -> Value {
        let lines: Vec<Value> = self
            .transcript
            .iter()
            .map(|(role, text)| json!({ "role": role, "text": text }))
            .collect();
        json!({
            "id": self.id,
            "channel": self.channel,
            "ask": self.ask,
            "transcript": lines,
            "repeats": self.repeats,
            "enabled": self.enabled,
            "started_at": self.started_at.to_rfc3339(),
            "ended_at": self.ended_at.to_rfc3339(),
            "updated_at": self.updated_at.to_rfc3339(),
        })
    }
}

#[derive(Debug, Clone)]
pub struct Hit {
    pub episode: Episode,
    pub score: f64,
    pub how: HitHow,
}

impl Hit {
    pub fn shown(&self) -> Value {
        let mut obj = self.episode.shown();
        if let Some(map) = obj.as_object_mut() {
            let rounded = (self.score * 1000.0).round() / 1000.0;
            map.insert("score".to_string(), json!(rounded));
            map.insert("how".to_string(), json!(self.how.as_str()));
        }
        obj
    }
}

/// Which episodes a question may use: those of one channel, of every channel of a chat plugin, or all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reach {
    pub channel: Option<String>,
    pub plugin: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub episodes: i64,
    pub without_vector: i64,
}
