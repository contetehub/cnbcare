//! Service catalog, rooms/doctors, protocols, and photo studio DTOs (package U, step U4).
//!
//! Mirror 1:1 of `pema_contracts.catalog`.

use std::fmt;
use std::str::FromStr;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::common::VnDatetime;
use crate::crm::RuleKey;

pub const HHMM_PATTERN: &str = r"^([01]\d|2[0-3]):[0-5]\d$";
pub const CODE_PATTERN: &str = r"^[a-z0-9][a-z0-9-]{1,39}$";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShiftIntervalOut {
    pub start: String,
    pub end: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceBasis {
    #[default]
    Net,
    List,
    Collected,
}

impl ServiceBasis {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Net => "net",
            Self::List => "list",
            Self::Collected => "collected",
        }
    }
}

impl fmt::Display for ServiceBasis {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ServiceBasis {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "net" => Ok(Self::Net),
            "list" => Ok(Self::List),
            "collected" => Ok(Self::Collected),
            other => Err(format!("unknown service basis: {other}")),
        }
    }
}

// --- services ---

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceTermsOut {
    pub version_no: i32,
    pub price_vnd: i64,
    #[serde(default)]
    pub rate_bp: Option<i32>,
    #[serde(default)]
    pub basis: Option<ServiceBasis>,
    pub duration_min: i32,
    pub buffer_min: i32,
    #[serde(default)]
    pub changed_by: Option<Uuid>,
    #[serde(with = "crate::common::vn_datetime")]
    pub created_at: VnDatetime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceOut {
    pub id: Uuid,
    pub code: String,
    pub name: String,
    pub active: bool,
    #[serde(default)]
    pub protocol_code: Option<String>,
    pub room_ids: Vec<Uuid>,
    pub price_vnd: i64,
    #[serde(default)]
    pub rate_bp: Option<i32>,
    #[serde(default)]
    pub basis: Option<ServiceBasis>,
    pub duration_min: i32,
    pub buffer_min: i32,
    pub terms_version: i32,
    pub version: i32,
}

/// Service with full snapshot history (flat JSON extension of [`ServiceOut`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceDetailOut {
    pub id: Uuid,
    pub code: String,
    pub name: String,
    pub active: bool,
    #[serde(default)]
    pub protocol_code: Option<String>,
    pub room_ids: Vec<Uuid>,
    pub price_vnd: i64,
    #[serde(default)]
    pub rate_bp: Option<i32>,
    #[serde(default)]
    pub basis: Option<ServiceBasis>,
    pub duration_min: i32,
    pub buffer_min: i32,
    pub terms_version: i32,
    pub version: i32,
    pub history: Vec<ServiceTermsOut>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceCreate {
    pub code: String,
    pub name: String,
    pub price_vnd: i64,
    #[serde(default)]
    pub rate_bp: i32,
    #[serde(default)]
    pub basis: ServiceBasis,
    pub duration_min: i32,
    #[serde(default)]
    pub buffer_min: i32,
    #[serde(default)]
    pub protocol_code: Option<String>,
    #[serde(default)]
    pub room_ids: Vec<Uuid>,
    #[serde(default = "default_true")]
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceUpdate {
    pub version: i32,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub active: Option<bool>,
    /// `Some(None)` (`"protocol_code": null`) detaches the protocol; `None` leaves it unchanged.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::common::double_option::deserialize"
    )]
    pub protocol_code: Option<Option<String>>,
    #[serde(default)]
    pub room_ids: Option<Vec<Uuid>>,
    #[serde(default)]
    pub price_vnd: Option<i64>,
    #[serde(default)]
    pub rate_bp: Option<i32>,
    #[serde(default)]
    pub basis: Option<ServiceBasis>,
    #[serde(default)]
    pub duration_min: Option<i32>,
    #[serde(default)]
    pub buffer_min: Option<i32>,
}

// --- rooms ---

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomOut {
    pub id: Uuid,
    pub name: String,
    pub capacity: i32,
    pub active: bool,
    pub version: i32,
}

fn default_capacity() -> i32 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomCreate {
    pub name: String,
    #[serde(default = "default_capacity")]
    pub capacity: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomUpdate {
    pub version: i32,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub capacity: Option<i32>,
    #[serde(default)]
    pub active: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomBlockOut {
    pub id: Uuid,
    pub room_id: Uuid,
    pub day: NaiveDate,
    pub start: String,
    pub end: String,
    pub reason: String,
    #[serde(default)]
    pub created_by: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomBlockCreate {
    pub room_id: Uuid,
    pub day: NaiveDate,
    pub start: String,
    pub end: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorResourceOut {
    pub user_id: Uuid,
    pub name: String,
    pub active: bool,
    pub has_shift: bool,
    pub shift: Vec<ShiftIntervalOut>,
    pub shift_minutes: i32,
    pub booked_count: i64,
    pub booked_minutes: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourcesOut {
    pub day: NaiveDate,
    pub doctors: Vec<DoctorResourceOut>,
    pub rooms: Vec<RoomOut>,
    pub blocks: Vec<RoomBlockOut>,
}

// --- protocols ---

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolMilestone {
    pub rule_key: RuleKey,
    pub day: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolOut {
    pub id: Uuid,
    pub code: String,
    pub name: String,
    pub milestones: Vec<ProtocolMilestone>,
    pub followup_days: Option<i32>,
    pub window_days: i32,
    pub active: bool,
    pub version: i32,
}

fn default_window_days() -> i32 {
    45
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtocolCreate {
    pub code: String,
    pub name: String,
    #[serde(default)]
    pub milestones: Vec<ProtocolMilestone>,
    #[serde(default)]
    pub followup_days: Option<i32>,
    #[serde(default = "default_window_days")]
    pub window_days: i32,
    #[serde(default = "default_true")]
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtocolUpdate {
    pub version: i32,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub milestones: Option<Vec<ProtocolMilestone>>,
    /// `Some(None)` (`"followup_days": null`) removes the review recommendation; `None` leaves unchanged.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::common::double_option::deserialize"
    )]
    pub followup_days: Option<Option<i32>>,
    #[serde(default)]
    pub window_days: Option<i32>,
    #[serde(default)]
    pub active: Option<bool>,
}

// --- studio ---

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StudioPhotoOut {
    pub id: Uuid,
    #[serde(with = "crate::common::vn_datetime")]
    pub taken_at: VnDatetime,
    pub view: String,
    pub region: String,
    #[serde(default)]
    pub session_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StudioOut {
    pub patient_id: Uuid,
    pub patient_code: String,
    pub patient_name: String,
    #[serde(default)]
    pub concern: Option<String>,
    pub view: String,
    pub views: Vec<String>,
    pub media_consent: bool,
    pub photos: Vec<StudioPhotoOut>,
}
