//! The settings of the conversations plugin, kept as one record in the plugin's storage.

use std::collections::{BTreeMap, BTreeSet};

use agent_proto::valid_channel_name;
use serde::{Deserialize, Serialize};

use crate::scenario_models::Scope;

pub const MAX_STAFF: usize = 200;
pub const MAX_CHANNELS: usize = 500;
pub const MAX_STAFF_ID_CHARS: usize = 100;
pub const MAX_RETENTION_DAYS: i32 = 3650;

fn default_true() -> bool {
    true
}

fn default_results() -> i32 {
    3
}

fn default_min_similarity() -> f64 {
    0.55
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelSetting {
    /// Keep this channel's conversations.
    #[serde(default)]
    pub enabled: bool,
    /// Ids of the people on this channel who are staff.
    #[serde(default)]
    pub staff: Vec<String>,
    /// Show the agent scenarios when it answers on this channel.
    #[serde(default = "default_true")]
    pub use_scenarios: bool,
}

impl Default for ChannelSetting {
    fn default() -> Self {
        Self {
            enabled: false,
            staff: Vec::new(),
            use_scenarios: true,
        }
    }
}

impl ChannelSetting {
    pub fn validate_and_normalize(mut self) -> Result<Self, String> {
        if self.staff.len() > MAX_STAFF {
            return Err(format!("at most {MAX_STAFF} staff ids allowed"));
        }
        let mut unique: BTreeSet<String> = BTreeSet::new();
        for raw in self.staff.drain(..) {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.chars().count() > MAX_STAFF_ID_CHARS {
                return Err("a staff id has at most 100 characters".to_string());
            }
            unique.insert(trimmed.to_string());
        }
        self.staff = unique.into_iter().collect();
        Ok(self)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScenarioSettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub scope: Scope,
    #[serde(default = "default_results")]
    pub results: i32,
    #[serde(default = "default_min_similarity")]
    pub min_similarity: f64,
}

impl Default for ScenarioSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            scope: Scope::Plugin,
            results: 3,
            min_similarity: 0.55,
        }
    }
}

impl ScenarioSettings {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=5).contains(&self.results) {
            return Err("results must be between 1 and 5".to_string());
        }
        if !self.min_similarity.is_finite()
            || !(0.2..=0.95).contains(&self.min_similarity)
        {
            return Err("min_similarity must be between 0.2 and 0.95".to_string());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default)]
    pub channels: BTreeMap<String, ChannelSetting>,
    /// Messages older than this many days are deleted; 0 keeps them forever.
    #[serde(default)]
    pub retention_days: i32,
    #[serde(default)]
    pub scenarios: ScenarioSettings,
}

impl Settings {
    pub fn validate_and_normalize(mut self) -> Result<Self, String> {
        if self.channels.len() > MAX_CHANNELS {
            return Err(format!("at most {MAX_CHANNELS} channels allowed"));
        }
        if !(0..=MAX_RETENTION_DAYS).contains(&self.retention_days) {
            return Err(format!(
                "retention_days must be between 0 and {MAX_RETENTION_DAYS}"
            ));
        }
        self.scenarios.validate()?;

        let mut normalized = BTreeMap::new();
        for (name, ch) in self.channels.into_iter() {
            if !valid_channel_name(&name) {
                return Err(format!("invalid channel name {name:?}"));
            }
            normalized.insert(name, ch.validate_and_normalize()?);
        }
        self.channels = normalized;
        Ok(self)
    }
}
