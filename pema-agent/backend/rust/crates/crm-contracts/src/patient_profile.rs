//! Patient 360 dialogs and cards (package U, step U9): alerts, clinical notes, expected return,
//! home care updates, templated brief, and service-plan finance tab.
//!
//! Mirror 1:1 of `pema_contracts.patient_profile`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::common::VnDatetime;
use crate::patients::{PatientOut, TreatmentPlanOut};

pub const MAX_ALERTS: usize = 20;
pub const MAX_ALERT_CHARS: usize = 200;
pub const MAX_TEXT_CHARS: usize = 4000;
pub const MAX_APP_UPDATE_CHARS: usize = 2000;
pub const EXPECTED_SOURCES: &[&str] = &[
    "doctor_recommendation",
    "service_protocol",
    "treatment_plan",
    "followup_automation",
];
pub const EXPECTED_RETURN_INVALID_MESSAGE: &str = "Nhập ngày hợp lệ, lý do và nguồn khuyến nghị.";
pub const CLINICAL_NOTE_BLANK_MESSAGE: &str =
    "Nhập tiền sử và nhận định/chẩn đoán do bác sĩ xác nhận.";
pub const BRIEF_BLANK_MESSAGE: &str = "Brief không được để trống.";
pub const AFTERCARE_BLANK_MESSAGE: &str = "Hãy nhập hướng dẫn.";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatientListView {
    #[default]
    All,
    Active,
    Next,
    Alerts,
}

impl PatientListView {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Active => "active",
            Self::Next => "next",
            Self::Alerts => "alerts",
        }
    }
}

impl fmt::Display for PatientListView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PatientListView {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "all" => Ok(Self::All),
            "active" => Ok(Self::Active),
            "next" => Ok(Self::Next),
            "alerts" => Ok(Self::Alerts),
            other => Err(format!("unknown patient list view: {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlertsUpdate {
    pub alerts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertsOut {
    pub alerts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClinicalNoteUpdate {
    pub history: String,
    pub diagnosis: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClinicalNoteOut {
    #[serde(default)]
    pub history: String,
    #[serde(default)]
    pub diagnosis: String,
    #[serde(default)]
    pub reviewed_by_name: Option<String>,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub reviewed_at: Option<VnDatetime>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedReturnUpdate {
    /// `YYYY-MM-DD` (validated by action so impossible dates produce the exact Vietnamese error).
    pub date: String,
    pub reason: String,
    /// One of [`EXPECTED_SOURCES`].
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpectedReturnOut {
    pub date: String,
    pub reason: String,
    pub source: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppUpdateKind {
    Aftercare,
}

impl AppUpdateKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Aftercare => "aftercare",
        }
    }
}

impl fmt::Display for AppUpdateKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AppUpdateKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "aftercare" => Ok(Self::Aftercare),
            other => Err(format!("unknown app update kind: {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppUpdateCreate {
    pub kind: AppUpdateKind,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppUpdateOut {
    pub id: Uuid,
    pub kind: AppUpdateKind,
    pub body: String,
    #[serde(with = "crate::common::vn_datetime")]
    pub created_at: VnDatetime,
    #[serde(default)]
    pub by_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefApprovedOut {
    pub id: Uuid,
    pub text: String,
    #[serde(default)]
    pub approved_by_name: Option<String>,
    #[serde(with = "crate::common::vn_datetime")]
    pub approved_at: VnDatetime,
    pub source_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefDraftOut {
    pub text: String,
    pub source_ids: Vec<String>,
    #[serde(default)]
    pub approved: Option<BriefApprovedOut>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BriefApprove {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatientFinanceTabOut {
    pub patient: PatientOut,
    pub plans: Vec<TreatmentPlanOut>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServicePlanCreate {
    pub service_id: Uuid,
    pub sessions: i32,
    #[serde(default)]
    pub discount_vnd: i64,
}
