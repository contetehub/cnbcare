//! Dashboard KPI DTOs.
//!
//! Mirror 1:1 of `pema_contracts.dashboard`.

use std::fmt;
use std::str::FromStr;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DashboardRange {
    #[default]
    Today,
    Week,
    Month,
}

impl DashboardRange {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Today => "today",
            Self::Week => "week",
            Self::Month => "month",
        }
    }
}

impl fmt::Display for DashboardRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DashboardRange {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "today" => Ok(Self::Today),
            "week" => Ok(Self::Week),
            "month" => Ok(Self::Month),
            other => Err(format!("unknown dashboard range: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DashboardScope {
    Clinic,
    Doctor,
}

impl DashboardScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Clinic => "clinic",
            Self::Doctor => "doctor",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppointmentKpis {
    pub total: i64,
    pub upcoming: i64,
    pub waiting: i64,
    pub in_progress: i64,
    pub completed: i64,
    pub missed: i64,
    pub cancelled: i64,
    pub visits: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatientKpis {
    pub seen: i64,
    pub new: i64,
    pub returning: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CareKpis {
    pub tasks_due: i64,
    pub tasks_resolved: i64,
    #[serde(default)]
    pub followup_completion_pct: Option<i32>,
    pub overdue_tasks: i64,
    pub overdue_patients: i64,
    pub contact_attempts: i64,
    pub contacts_reached: i64,
    #[serde(default)]
    pub contact_rate_pct: Option<i32>,
    pub booked_after_care: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardKpisOut {
    pub range: DashboardRange,
    pub scope: DashboardScope,
    pub starts_on: NaiveDate,
    pub ends_on: NaiveDate,
    #[serde(default)]
    pub appointments: Option<AppointmentKpis>,
    #[serde(default)]
    pub patients: Option<PatientKpis>,
    #[serde(default)]
    pub care: Option<CareKpis>,
}
