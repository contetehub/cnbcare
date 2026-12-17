//! Admin DTOs for clinic-level operations (`clinic.audit_log`).
//!
//! Mirror 1:1 of `pema_contracts.admin`.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::common::{JsonObject, VnDatetime};
use crate::roles::{ActorType, Role};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditLogOut {
    pub id: i64,
    #[serde(with = "crate::common::vn_datetime")]
    pub occurred_at: VnDatetime,
    pub actor_type: ActorType,
    pub actor_user_id: Option<Uuid>,
    pub actor_role: Option<Role>,
    pub action: String,
    pub entity_type: String,
    pub entity_id: Option<String>,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub details: Option<JsonObject>,
}
