//! Action layer contract: [`ActionSource`], [`ActionContext`], [`AuditRecord`], [`ActionResult`].
//!
//! Mirror of `pema_contracts.actions`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::common::{JsonObject, VnDatetime};
use crate::roles::{ActorType, Role};

/// Where an action invocation originated.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionSource {
    #[default]
    Ui,
    Agent,
    Scheduler,
    Webhook,
    System,
}

impl ActionSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ui => "ui",
            Self::Agent => "agent",
            Self::Scheduler => "scheduler",
            Self::Webhook => "webhook",
            Self::System => "system",
        }
    }
}

impl fmt::Display for ActionSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ActionSource {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "ui" => Ok(Self::Ui),
            "agent" => Ok(Self::Agent),
            "scheduler" => Ok(Self::Scheduler),
            "webhook" => Ok(Self::Webhook),
            "system" => Ok(Self::System),
            other => Err(format!("unknown action source: {other}")),
        }
    }
}

/// Who is calling an action. Built by the API layer from a verified session or gateway token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionContext {
    pub clinic_id: Uuid,
    pub actor_type: ActorType,
    #[serde(default)]
    pub actor_user_id: Option<Uuid>,
    #[serde(default)]
    pub actor_role: Option<Role>,
    #[serde(default)]
    pub source: ActionSource,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

impl ActionContext {
    pub fn user(
        clinic_id: Uuid,
        user_id: Uuid,
        role: Role,
        request_id: Option<String>,
        idempotency_key: Option<String>,
    ) -> Self {
        Self {
            clinic_id,
            actor_type: ActorType::User,
            actor_user_id: Some(user_id),
            actor_role: Some(role),
            source: ActionSource::Ui,
            request_id,
            idempotency_key,
        }
    }

    pub fn agent(clinic_id: Uuid, request_id: Option<String>) -> Self {
        Self {
            clinic_id,
            actor_type: ActorType::Agent,
            actor_user_id: None,
            actor_role: None,
            source: ActionSource::Agent,
            request_id,
            idempotency_key: None,
        }
    }

    pub fn scheduler(clinic_id: Uuid) -> Self {
        Self {
            clinic_id,
            actor_type: ActorType::Scheduler,
            actor_user_id: None,
            actor_role: None,
            source: ActionSource::Scheduler,
            request_id: None,
            idempotency_key: None,
        }
    }

    pub fn system(clinic_id: Uuid) -> Self {
        Self {
            clinic_id,
            actor_type: ActorType::System,
            actor_user_id: None,
            actor_role: None,
            source: ActionSource::System,
            request_id: None,
            idempotency_key: None,
        }
    }
}

/// What an action writes to `clinic.audit_log` (append-only).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditRecord {
    pub action: String,
    pub entity_type: String,
    #[serde(default)]
    pub entity_id: Option<String>,
    /// Field names and ids only. Never message text or PII values.
    #[serde(default)]
    pub details: Option<JsonObject>,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub occurred_at: Option<VnDatetime>,
}

/// Envelope for action results when returning audit metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionResult<T> {
    pub data: T,
    #[serde(default)]
    pub audit_id: Option<i64>,
    #[serde(default)]
    pub idempotent_replay: bool,
}
