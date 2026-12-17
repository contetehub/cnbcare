//! DTOs of the external agent gateway (`/api/v1/agent-gateway`).
//!
//! Mirror 1:1 of `pema_contracts.agent_gateway`.
//! Boundary invariants L2–L5 (`.claude/rules/agent-crm-boundary.md`):
//! responses carry only free slots or appointment metadata for one chat link — never patient name,
//! phone, doctor name, patient id, or internal staff notes.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::appointments::AppointmentStatus;
use crate::common::VnDatetime;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreeDay {
    pub day: NaiveDate,
    #[serde(with = "crate::common::vec_vn_datetime")]
    pub starts: Vec<VnDatetime>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreeSlotsOut {
    pub duration_min: i32,
    pub days: Vec<FreeDay>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContactSave {
    pub full_name: String,
    pub phone: String,
    #[serde(default)]
    pub messages_consent: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactOut {
    pub created: bool,
    pub messages_consent: Option<bool>,
}

fn default_duration_min() -> i32 {
    30
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentBooking {
    #[serde(with = "crate::common::vn_datetime")]
    pub starts_at: VnDatetime,
    #[serde(default = "default_duration_min")]
    pub duration_min: i32,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentReschedule {
    #[serde(with = "crate::common::vn_datetime")]
    pub starts_at: VnDatetime,
    #[serde(default)]
    pub duration_min: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentCancel {
    pub reason: String,
}

/// Appointment view exposed to the agent (no internal note, no patient name/phone, no doctor).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentAppointmentOut {
    pub id: Uuid,
    #[serde(with = "crate::common::vn_datetime")]
    pub starts_at: VnDatetime,
    pub duration_min: i32,
    pub status: AppointmentStatus,
}

/// Reminder metadata exposed to the agent (L3: ids, channel, external_id, time, status only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReminderOut {
    pub appointment_id: Uuid,
    pub channel: String,
    pub external_id: String,
    #[serde(with = "crate::common::vn_datetime")]
    pub starts_at: VnDatetime,
    pub duration_min: i32,
    pub status: AppointmentStatus,
    #[serde(with = "crate::common::vn_datetime")]
    pub updated_at: VnDatetime,
}
