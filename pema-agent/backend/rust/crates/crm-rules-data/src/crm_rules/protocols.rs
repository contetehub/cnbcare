//! Protocol configuration the rule engine reads (`clinic.protocol`).
//!
//! Ported 1:1 from `pema/clinic/crm_rules/protocols.py`.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crm_contracts::crm::RuleKey;

use crate::crm_rules::rules::LASER_PROTOCOL_ID;

pub const DEFAULT_WINDOW_DAYS: i32 = 45;
pub const DEFAULT_FOLLOWUP_DAYS: i32 = 30;
pub const DEFAULT_PROTOCOL_NAME: &str = "Laser CO2";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolConfig {
    pub code: String,
    pub name: String,
    pub milestones: HashMap<RuleKey, i32>,
    pub followup_days: Option<i32>,
    pub window_days: i32,
    pub active: bool,
}

impl ProtocolConfig {
    /// Day offset of rule `key` for a session of this protocol.
    pub fn delay_for(&self, key: RuleKey, rule_delay_days: i32) -> i32 {
        self.milestones.get(&key).copied().unwrap_or(rule_delay_days)
    }
}

/// Built-in default protocol table (`laser-co2` -> D+1/D+3/D+7, D+30 follow-up, 45-day window).
pub fn default_protocols() -> HashMap<String, ProtocolConfig> {
    let mut milestones = HashMap::with_capacity(3);
    milestones.insert(RuleKey::D1, 1);
    milestones.insert(RuleKey::D3, 3);
    milestones.insert(RuleKey::D7, 7);

    let mut map = HashMap::with_capacity(1);
    map.insert(
        LASER_PROTOCOL_ID.to_string(),
        ProtocolConfig {
            code: LASER_PROTOCOL_ID.to_string(),
            name: DEFAULT_PROTOCOL_NAME.to_string(),
            milestones,
            followup_days: Some(DEFAULT_FOLLOWUP_DAYS),
            window_days: DEFAULT_WINDOW_DAYS,
            active: true,
        },
    );
    map
}

/// The configuration of `code`: the stored one, else the built-in default (`laser-co2`), else `None`.
pub fn protocol_for(
    protocols: Option<&HashMap<String, ProtocolConfig>>,
    code: Option<&str>,
) -> Option<ProtocolConfig> {
    let code = code?;
    if let Some(map) = protocols {
        if let Some(cfg) = map.get(code) {
            return Some(cfg.clone());
        }
    }
    default_protocols().remove(code)
}
