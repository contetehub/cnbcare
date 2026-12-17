//! Appointment and schedule board DTOs (`clinic.appointment`).
//!
//! Mirror 1:1 of `pema_contracts.appointments`.

use std::fmt;
use std::str::FromStr;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::common::VnDatetime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppointmentStatus {
    Booked,
    Confirmed,
    Arrived,
    InProgress,
    Completed,
    Cancelled,
    Missed,
}

impl AppointmentStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Booked => "booked",
            Self::Confirmed => "confirmed",
            Self::Arrived => "arrived",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Missed => "missed",
        }
    }
}

impl fmt::Display for AppointmentStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AppointmentStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "booked" => Ok(Self::Booked),
            "confirmed" => Ok(Self::Confirmed),
            "arrived" => Ok(Self::Arrived),
            "in_progress" => Ok(Self::InProgress),
            "completed" => Ok(Self::Completed),
            "cancelled" => Ok(Self::Cancelled),
            "missed" => Ok(Self::Missed),
            other => Err(format!("unknown appointment status: {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppointmentOut {
    pub id: Uuid,
    pub patient_id: Uuid,
    pub patient_code: String,
    pub doctor_id: Option<Uuid>,
    #[serde(default)]
    pub room_id: Option<Uuid>,
    #[serde(with = "crate::common::vn_datetime")]
    pub starts_at: VnDatetime,
    pub duration_min: i32,
    pub status: AppointmentStatus,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub cancel_reason: Option<String>,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub cancelled_at: Option<VnDatetime>,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub missed_at: Option<VnDatetime>,
    #[serde(default)]
    pub created_by: Option<Uuid>,
    pub version: i32,
}

fn default_duration_min() -> i32 {
    30
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppointmentCreate {
    pub patient_id: Uuid,
    #[serde(default)]
    pub doctor_id: Option<Uuid>,
    #[serde(default)]
    pub room_id: Option<Uuid>,
    #[serde(with = "crate::common::vn_datetime")]
    pub starts_at: VnDatetime,
    #[serde(default = "default_duration_min")]
    pub duration_min: i32,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub crm_task_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppointmentUpdate {
    pub version: i32,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::common::double_option::deserialize"
    )]
    pub doctor_id: Option<Option<Uuid>>,
    /// Send `null` (`Some(None)`) to take the room off the visit; omit (`None`) to keep unchanged.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::common::double_option::deserialize"
    )]
    pub room_id: Option<Option<Uuid>>,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub starts_at: Option<VnDatetime>,
    #[serde(default)]
    pub duration_min: Option<i32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::common::double_option::deserialize"
    )]
    pub note: Option<Option<String>>,
}

/// Body for check-in / cancel / miss / confirm / complete transitions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppointmentTransition {
    pub version: i32,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleView {
    Day,
    Week,
}

impl ScheduleView {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Week => "week",
        }
    }
}

/// One row of the schedule board (flat JSON extension of [`AppointmentOut`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleItem {
    pub id: Uuid,
    pub patient_id: Uuid,
    pub patient_code: String,
    pub doctor_id: Option<Uuid>,
    #[serde(default)]
    pub room_id: Option<Uuid>,
    #[serde(with = "crate::common::vn_datetime")]
    pub starts_at: VnDatetime,
    pub duration_min: i32,
    pub status: AppointmentStatus,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub cancel_reason: Option<String>,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub cancelled_at: Option<VnDatetime>,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub missed_at: Option<VnDatetime>,
    #[serde(default)]
    pub created_by: Option<Uuid>,
    pub version: i32,
    #[serde(default)]
    pub patient_name: Option<String>,
    #[serde(default)]
    pub doctor_name: Option<String>,
    #[serde(default)]
    pub room_name: Option<String>,
    #[serde(default)]
    pub created_by_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleDoctor {
    pub id: Uuid,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleRoom {
    pub id: Uuid,
    pub name: String,
    pub capacity: i32,
    pub active: bool,
    pub version: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleBlock {
    pub id: Uuid,
    pub room_id: Uuid,
    pub day: NaiveDate,
    /// `HH:MM`, clinic time.
    pub start: String,
    /// `HH:MM`, clinic time.
    pub end: String,
    pub reason: String,
    #[serde(default)]
    pub created_by: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleOut {
    pub view: ScheduleView,
    pub from_day: NaiveDate,
    pub to_day: NaiveDate,
    #[serde(default)]
    pub doctor_id: Option<Uuid>,
    pub items: Vec<ScheduleItem>,
    pub doctors: Vec<ScheduleDoctor>,
    #[serde(default)]
    pub rooms: Vec<ScheduleRoom>,
    #[serde(default)]
    pub blocks: Vec<ScheduleBlock>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreeSlotOut {
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub starts_at: Option<VnDatetime>,
}
