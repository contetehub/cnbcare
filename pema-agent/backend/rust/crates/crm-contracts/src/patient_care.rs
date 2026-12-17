//! Plans, sessions, consult notes, and clinical photos of one patient (package U, step U3).
//!
//! Mirror 1:1 of `pema_contracts.patient_care`.

use std::fmt;
use std::str::FromStr;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::common::VnDatetime;

pub const MAX_PLAN_SESSIONS: i32 = 20;
pub const MEDIA_MAX_BYTES: usize = 8 * 1024 * 1024;
pub const MEDIA_MIME_TYPES: &[&str] = &["image/jpeg", "image/png", "image/webp"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Planned,
    Active,
    Completed,
    Abandoned,
    Cancelled,
}

impl PlanStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Active => "active",
            Self::Completed => "completed",
            Self::Abandoned => "abandoned",
            Self::Cancelled => "cancelled",
        }
    }
}

impl fmt::Display for PlanStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PlanStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "planned" => Ok(Self::Planned),
            "active" => Ok(Self::Active),
            "completed" => Ok(Self::Completed),
            "abandoned" => Ok(Self::Abandoned),
            "cancelled" => Ok(Self::Cancelled),
            other => Err(format!("unknown plan status: {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanCreate {
    pub title: String,
    pub service_code: String,
    pub total_sessions: i32,
    #[serde(default)]
    pub goal: Option<String>,
    #[serde(default)]
    pub episode_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanUpdate {
    pub version: i32,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub total_sessions: Option<i32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::common::double_option::deserialize"
    )]
    pub goal: Option<Option<String>>,
    #[serde(default)]
    pub status: Option<PlanStatus>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionCreate {
    pub performed_on: NaiveDate,
    #[serde(default)]
    pub plan_id: Option<Uuid>,
    pub session_type: String,
    #[serde(default)]
    pub protocol_id: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub view: Option<String>,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub aftercare: String,
    #[serde(default)]
    pub next_visit_on: Option<NaiveDate>,
    #[serde(default = "default_true")]
    pub complete: bool,
    #[serde(default)]
    pub with_photo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionComplete {
    pub version: i32,
    #[serde(default)]
    pub performed_on: Option<NaiveDate>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub aftercare: Option<String>,
    #[serde(default)]
    pub next_visit_on: Option<NaiveDate>,
    #[serde(default)]
    pub with_photo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionReview {
    pub version: i32,
}

fn default_version() -> i32 {
    1
}

/// A session with its clinical text (flat JSON extension of `TreatmentSessionOut`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDetailOut {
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
    pub patient_id: Uuid,
    #[serde(default)]
    pub doctor_name: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub aftercare: Option<String>,
    #[serde(default)]
    pub reviewed_by: Option<Uuid>,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub reviewed_at: Option<VnDatetime>,
    #[serde(default)]
    pub consent_id: Option<Uuid>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsultNoteStatus {
    Draft,
    Approved,
}

impl ConsultNoteStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Approved => "approved",
        }
    }
}

impl fmt::Display for ConsultNoteStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ConsultNoteStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "draft" => Ok(Self::Draft),
            "approved" => Ok(Self::Approved),
            other => Err(format!("unknown consult note status: {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsultNoteDraftCreate {
    pub input_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsultNoteApprove {
    pub version: i32,
    #[serde(default)]
    pub body: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsultNoteOut {
    pub id: Uuid,
    pub patient_id: Uuid,
    pub status: ConsultNoteStatus,
    pub source_text: String,
    pub body: String,
    #[serde(default)]
    pub created_by: Option<Uuid>,
    #[serde(default)]
    pub created_by_name: Option<String>,
    #[serde(default)]
    pub approved_by: Option<Uuid>,
    #[serde(default)]
    pub approved_by_name: Option<String>,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub approved_at: Option<VnDatetime>,
    #[serde(with = "crate::common::vn_datetime")]
    pub created_at: VnDatetime,
    pub version: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaStage {
    Before,
    After,
}

impl MediaStage {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Before => "before",
            Self::After => "after",
        }
    }
}

impl fmt::Display for MediaStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MediaStage {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "before" => Ok(Self::Before),
            "after" => Ok(Self::After),
            other => Err(format!("unknown media stage: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaStatus {
    Pending,
    Uploaded,
    Confirmed,
}

impl MediaStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Uploaded => "uploaded",
            Self::Confirmed => "confirmed",
        }
    }
}

impl fmt::Display for MediaStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MediaStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "pending" => Ok(Self::Pending),
            "uploaded" => Ok(Self::Uploaded),
            "confirmed" => Ok(Self::Confirmed),
            other => Err(format!("unknown media status: {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaUploadIntent {
    pub stage: MediaStage,
    pub mime: String,
    pub size_bytes: i64,
    #[serde(default)]
    pub session_id: Option<Uuid>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub view: Option<String>,
}

fn default_put_method() -> String {
    "PUT".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaUploadTarget {
    pub media_id: Uuid,
    pub upload_path: String,
    #[serde(default = "default_put_method")]
    pub method: String,
    pub mime: String,
    pub max_bytes: i64,
    #[serde(with = "crate::common::vn_datetime")]
    pub expires_at: VnDatetime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaOut {
    pub id: Uuid,
    pub patient_id: Uuid,
    #[serde(default)]
    pub session_id: Option<Uuid>,
    pub stage: MediaStage,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub view: Option<String>,
    pub mime: String,
    pub size_bytes: i64,
    pub status: MediaStatus,
    pub consent_id: Uuid,
    pub consent_active: bool,
    #[serde(default)]
    pub uploaded_by: Option<Uuid>,
    #[serde(default)]
    pub uploaded_by_name: Option<String>,
    #[serde(with = "crate::common::vn_datetime")]
    pub created_at: VnDatetime,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub confirmed_at: Option<VnDatetime>,
    pub content_path: String,
    pub version: i32,
}
