//! Patient and Patient 360 DTOs (`clinic.patient`, `episode`, `treatment_plan`,
//! `treatment_session`, `consent`).
//!
//! Mirror 1:1 of `pema_contracts.patients`.

use std::fmt;
use std::str::FromStr;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::appointments::AppointmentOut;
use crate::common::VnDatetime;
use crate::crm::{CrmActivityOut, CrmProfile, CrmTaskOut};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Gender {
    Female,
    Male,
    Other,
    #[default]
    Unknown,
}

impl Gender {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Female => "female",
            Self::Male => "male",
            Self::Other => "other",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for Gender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Gender {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "female" => Ok(Self::Female),
            "male" => Ok(Self::Male),
            "other" => Ok(Self::Other),
            "unknown" => Ok(Self::Unknown),
            other => Err(format!("unknown gender: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsentKind {
    Messaging,
    Marketing,
    Media,
    DataProcessing,
}

impl ConsentKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Messaging => "messaging",
            Self::Marketing => "marketing",
            Self::Media => "media",
            Self::DataProcessing => "data_processing",
        }
    }
}

impl fmt::Display for ConsentKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ConsentKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "messaging" => Ok(Self::Messaging),
            "marketing" => Ok(Self::Marketing),
            "media" => Ok(Self::Media),
            "data_processing" => Ok(Self::DataProcessing),
            other => Err(format!("unknown consent kind: {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatientOut {
    pub id: Uuid,
    pub code: String,
    pub full_name: String,
    #[serde(default)]
    pub phone: Option<String>,
    #[serde(default)]
    pub birth_date: Option<NaiveDate>,
    #[serde(default)]
    pub gender: Gender,
    #[serde(default)]
    pub doctor_id: Option<Uuid>,
    #[serde(default)]
    pub doctor_name: Option<String>,
    #[serde(default)]
    pub cs_owner_id: Option<Uuid>,
    #[serde(default)]
    pub cs_owner_name: Option<String>,
    #[serde(default)]
    pub marketing_opt_out: bool,
    #[serde(default)]
    pub first_contact_at: Option<NaiveDate>,
    #[serde(default)]
    pub source: Option<String>,
    pub version: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatientCreate {
    #[serde(default)]
    pub code: Option<String>,
    pub full_name: String,
    #[serde(default)]
    pub phone: Option<String>,
    #[serde(default)]
    pub birth_date: Option<NaiveDate>,
    #[serde(default)]
    pub gender: Gender,
    #[serde(default)]
    pub doctor_id: Option<Uuid>,
    #[serde(default)]
    pub cs_owner_id: Option<Uuid>,
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatientUpdate {
    pub version: i32,
    #[serde(default)]
    pub full_name: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::common::double_option::deserialize"
    )]
    pub phone: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::common::double_option::deserialize"
    )]
    pub birth_date: Option<Option<NaiveDate>>,
    #[serde(default)]
    pub gender: Option<Gender>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::common::double_option::deserialize"
    )]
    pub doctor_id: Option<Option<Uuid>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::common::double_option::deserialize"
    )]
    pub cs_owner_id: Option<Option<Uuid>>,
    #[serde(default)]
    pub marketing_opt_out: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpisodeOut {
    pub id: Uuid,
    pub title: String,
    pub status: String,
    pub started_on: NaiveDate,
    #[serde(default)]
    pub closed_on: Option<NaiveDate>,
}

fn default_version() -> i32 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreatmentPlanOut {
    pub id: Uuid,
    pub episode_id: Option<Uuid>,
    pub service_code: String,
    pub title: String,
    pub total_sessions: i32,
    pub completed_sessions: i32,
    pub status: String,
    #[serde(default)]
    pub goal: Option<String>,
    #[serde(default)]
    pub doctor_id: Option<Uuid>,
    #[serde(default = "default_version")]
    pub version: i32,
    #[serde(default)]
    pub unit_price_vnd: Option<i64>,
    #[serde(default)]
    pub discount_vnd: Option<i64>,
    #[serde(default)]
    pub agreed_price_vnd: Option<i64>,
    #[serde(default)]
    pub service_terms_version: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreatmentSessionOut {
    pub id: Uuid,
    pub plan_id: Option<Uuid>,
    #[serde(with = "crate::common::vn_datetime")]
    pub performed_at: VnDatetime,
    pub doctor_id: Option<Uuid>,
    #[serde(default)]
    pub protocol_id: Option<String>,
    pub title: String,
    pub status: String,
    #[serde(default)]
    pub session_type: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub view: Option<String>,
    #[serde(default)]
    pub next_visit_on: Option<NaiveDate>,
    #[serde(default)]
    pub reviewed: bool,
    #[serde(default = "default_version")]
    pub version: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsentOut {
    pub id: Uuid,
    pub kind: ConsentKind,
    pub granted: bool,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub granted_at: Option<VnDatetime>,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub revoked_at: Option<VnDatetime>,
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsentCreate {
    pub kind: ConsentKind,
    pub granted: bool,
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineEvent {
    pub id: String,
    #[serde(with = "crate::common::vn_datetime")]
    pub at: VnDatetime,
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub by: Option<String>,
    #[serde(default)]
    pub source_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Patient360 {
    pub patient: PatientOut,
    pub profile: CrmProfile,
    #[serde(default)]
    pub episodes: Vec<EpisodeOut>,
    #[serde(default)]
    pub plans: Vec<TreatmentPlanOut>,
    #[serde(default)]
    pub recent_sessions: Vec<TreatmentSessionOut>,
    #[serde(default)]
    pub appointments: Vec<AppointmentOut>,
    #[serde(default)]
    pub open_tasks: Vec<CrmTaskOut>,
    #[serde(default)]
    pub recent_activities: Vec<CrmActivityOut>,
    #[serde(default)]
    pub consents: Vec<ConsentOut>,
    #[serde(default)]
    pub timeline: Vec<TimelineEvent>,
    #[serde(default)]
    pub alerts: Vec<String>,
}
