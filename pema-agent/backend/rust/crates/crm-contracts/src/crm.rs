//! CRM DTOs: rules, tasks, activities, profiles, and segments (`clinic.crm_rule/crm_task/crm_activity`).
//!
//! Mirror 1:1 of `pema_contracts.crm`.

use std::fmt;
use std::str::FromStr;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::appointments::AppointmentCreate;
use crate::common::{JsonObject, VnDatetime};

/// The 10 automation rules plus `manual` tasks created by staff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleKey {
    D1,
    D3,
    D7,
    Due,
    Overdue,
    NoShow,
    Abandoned,
    #[serde(rename = "dormant90")]
    Dormant90,
    #[serde(rename = "dormant180")]
    Dormant180,
    Birthday,
    Manual,
}

impl RuleKey {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::D1 => "d1",
            Self::D3 => "d3",
            Self::D7 => "d7",
            Self::Due => "due",
            Self::Overdue => "overdue",
            Self::NoShow => "no_show",
            Self::Abandoned => "abandoned",
            Self::Dormant90 => "dormant90",
            Self::Dormant180 => "dormant180",
            Self::Birthday => "birthday",
            Self::Manual => "manual",
        }
    }
}

impl fmt::Display for RuleKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RuleKey {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "d1" => Ok(Self::D1),
            "d3" => Ok(Self::D3),
            "d7" => Ok(Self::D7),
            "due" => Ok(Self::Due),
            "overdue" => Ok(Self::Overdue),
            "no_show" => Ok(Self::NoShow),
            "abandoned" => Ok(Self::Abandoned),
            "dormant90" => Ok(Self::Dormant90),
            "dormant180" => Ok(Self::Dormant180),
            "birthday" => Ok(Self::Birthday),
            "manual" => Ok(Self::Manual),
            other => Err(format!("unknown rule_key: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskPriority {
    High,
    Normal,
    Low,
}

impl TaskPriority {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Normal => "normal",
            Self::Low => "low",
        }
    }
}

impl fmt::Display for TaskPriority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TaskPriority {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "high" => Ok(Self::High),
            "normal" => Ok(Self::Normal),
            "low" => Ok(Self::Low),
            other => Err(format!("unknown task priority: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Open,
    Rescheduled,
    Resolved,
    Superseded,
}

impl TaskStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Rescheduled => "rescheduled",
            Self::Resolved => "resolved",
            Self::Superseded => "superseded",
        }
    }
}

impl fmt::Display for TaskStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TaskStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "open" => Ok(Self::Open),
            "rescheduled" => Ok(Self::Rescheduled),
            "resolved" => Ok(Self::Resolved),
            "superseded" => Ok(Self::Superseded),
            other => Err(format!("unknown task status: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrmChannel {
    Call,
    Zalo,
    Sms,
    InternalNote,
}

impl CrmChannel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Call => "call",
            Self::Zalo => "zalo",
            Self::Sms => "sms",
            Self::InternalNote => "internal_note",
        }
    }
}

impl fmt::Display for CrmChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CrmChannel {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "call" => Ok(Self::Call),
            "zalo" => Ok(Self::Zalo),
            "sms" => Ok(Self::Sms),
            "internal_note" => Ok(Self::InternalNote),
            other => Err(format!("unknown crm channel: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrmOutcome {
    Unanswered,
    Callback,
    NoNeed,
    Busy,
    Booked,
    Doctor,
    Reaction,
    Complaint,
    Optout,
    Invalid,
}

impl CrmOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unanswered => "unanswered",
            Self::Callback => "callback",
            Self::NoNeed => "no_need",
            Self::Busy => "busy",
            Self::Booked => "booked",
            Self::Doctor => "doctor",
            Self::Reaction => "reaction",
            Self::Complaint => "complaint",
            Self::Optout => "optout",
            Self::Invalid => "invalid",
        }
    }
}

impl fmt::Display for CrmOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CrmOutcome {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "unanswered" => Ok(Self::Unanswered),
            "callback" => Ok(Self::Callback),
            "no_need" => Ok(Self::NoNeed),
            "busy" => Ok(Self::Busy),
            "booked" => Ok(Self::Booked),
            "doctor" => Ok(Self::Doctor),
            "reaction" => Ok(Self::Reaction),
            "complaint" => Ok(Self::Complaint),
            "optout" => Ok(Self::Optout),
            "invalid" => Ok(Self::Invalid),
            other => Err(format!("unknown crm outcome: {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CrmRuleOut {
    pub id: Uuid,
    pub rule_key: RuleKey,
    pub name: String,
    pub trigger: String,
    pub delay_days: i32,
    pub suggested_action: String,
    pub priority: TaskPriority,
    pub active: bool,
    #[serde(default)]
    pub conditions: JsonObject,
    pub version: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrmRuleUpdate {
    pub version: i32,
    #[serde(default)]
    pub active: Option<bool>,
    #[serde(default)]
    pub delay_days: Option<i32>,
    #[serde(default)]
    pub priority: Option<TaskPriority>,
    #[serde(default)]
    pub suggested_action: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrmTaskOut {
    pub id: Uuid,
    pub patient_id: Uuid,
    pub patient_code: String,
    pub rule_key: RuleKey,
    pub task_key: String,
    pub reason: String,
    pub priority: TaskPriority,
    pub status: TaskStatus,
    #[serde(default)]
    pub owner_user_id: Option<Uuid>,
    #[serde(default)]
    pub owner_name: Option<String>,
    #[serde(with = "crate::common::vn_datetime")]
    pub due_at: VnDatetime,
    #[serde(with = "crate::common::vn_datetime")]
    pub created_at: VnDatetime,
    pub suggested_action: String,
    #[serde(default)]
    pub source_event_id: Option<String>,
    #[serde(default)]
    pub related_appointment_id: Option<Uuid>,
    #[serde(default)]
    pub resolution: Option<String>,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub resolved_at: Option<VnDatetime>,
    pub version: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrmTaskResolve {
    pub version: i32,
    pub outcome: CrmOutcome,
    pub channel: CrmChannel,
    pub note: String,
    pub owner_user_id: Uuid,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub next_action_at: Option<VnDatetime>,
    #[serde(default)]
    pub priority: Option<TaskPriority>,
    #[serde(default)]
    pub booking: Option<AppointmentCreate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrmActivityOut {
    pub id: Uuid,
    pub patient_id: Uuid,
    pub task_id: Option<Uuid>,
    /// `'cskh'` or `'complaint'`.
    pub kind: String,
    pub channel: CrmChannel,
    pub outcome: Option<CrmOutcome>,
    pub note: String,
    pub actor_user_id: Option<Uuid>,
    #[serde(default)]
    pub actor_name: Option<String>,
    #[serde(with = "crate::common::vn_datetime")]
    pub occurred_at: VnDatetime,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub next_action_at: Option<VnDatetime>,
    #[serde(default)]
    pub related_appointment_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrmActivityCreate {
    pub patient_id: Uuid,
    #[serde(default)]
    pub task_id: Option<Uuid>,
    pub channel: CrmChannel,
    #[serde(default)]
    pub outcome: Option<CrmOutcome>,
    pub note: String,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub next_action_at: Option<VnDatetime>,
}

fn default_risk_level() -> String {
    "normal".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrmProfile {
    pub lifecycle_stage: String,
    #[serde(default)]
    pub last_visit_at: Option<NaiveDate>,
    #[serde(default)]
    pub expected_next_visit_at: Option<NaiveDate>,
    #[serde(default)]
    pub expected_visit_source: Option<String>,
    #[serde(default)]
    pub overdue_days: i32,
    #[serde(default)]
    pub remaining_sessions: i32,
    #[serde(default = "default_risk_level")]
    pub risk_level: String,
    #[serde(default)]
    pub marketing_opt_out: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrmSegmentKey {
    New,
    Returning,
    Treating,
    Dormant,
    Reactivated,
    AtRisk,
}

impl CrmSegmentKey {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Returning => "returning",
            Self::Treating => "treating",
            Self::Dormant => "dormant",
            Self::Reactivated => "reactivated",
            Self::AtRisk => "at_risk",
        }
    }
}

impl fmt::Display for CrmSegmentKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CrmSegmentKey {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "new" => Ok(Self::New),
            "returning" => Ok(Self::Returning),
            "treating" => Ok(Self::Treating),
            "dormant" => Ok(Self::Dormant),
            "reactivated" => Ok(Self::Reactivated),
            "at_risk" => Ok(Self::AtRisk),
            other => Err(format!("unknown crm segment key: {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrmSegmentCount {
    pub key: CrmSegmentKey,
    pub count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrmSegmentsOut {
    pub total_patients: i64,
    pub segments: Vec<CrmSegmentCount>,
    pub marketing_opt_out: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrmSegmentPatientOut {
    pub patient_id: Uuid,
    pub patient_code: String,
    pub full_name: String,
    pub version: i32,
    pub lifecycle_stage: CrmSegmentKey,
    #[serde(default)]
    pub last_visit_at: Option<NaiveDate>,
    #[serde(default)]
    pub expected_next_visit_at: Option<NaiveDate>,
    pub overdue_days: i32,
    pub remaining_sessions: i32,
    pub risk_level: String,
    pub marketing_opt_out: bool,
    #[serde(default)]
    pub cs_owner_name: Option<String>,
}
