//! Retention periods of one run: days per data group (`0` = keep forever).
//!
//! Ported 1:1 from `pema/retention/policy.py`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crm_contracts::Settings;

/// Which process runs a retention group (also written as `scope` in the audit row).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Clinic,
}

impl Scope {
    pub const ALL: &'static [Scope] = &[Self::Clinic];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Clinic => "clinic",
        }
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Scope {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "clinic" => Ok(Self::Clinic),
            other => Err(format!("unknown retention scope: {other}")),
        }
    }
}

#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum RetentionPolicyError {
    #[error("batch_size must be at least 1")]
    InvalidBatchSize,
}

/// Days per data group (`0` keeps the data forever) and batch size for each delete statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetentionPolicy {
    pub auth_session_days: u32,
    pub batch_size: u32,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            auth_session_days: 1,
            batch_size: 500,
        }
    }
}

impl RetentionPolicy {
    /// Construct a validated policy (`batch_size >= 1`).
    pub fn new(auth_session_days: u32, batch_size: u32) -> Result<Self, RetentionPolicyError> {
        if batch_size < 1 {
            return Err(RetentionPolicyError::InvalidBatchSize);
        }
        Ok(Self {
            auth_session_days,
            batch_size,
        })
    }

    /// Build a [`RetentionPolicy`] from platform [`Settings`] (`PEMA_RETENTION_*`).
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            auth_session_days: settings.retention_auth_session_days,
            batch_size: settings.retention_batch_size.max(1),
        }
    }
}

/// Free-function alias of [`RetentionPolicy::from_settings`] matching `policy.py`.
pub fn policy_from_settings(settings: &Settings) -> RetentionPolicy {
    RetentionPolicy::from_settings(settings)
}
