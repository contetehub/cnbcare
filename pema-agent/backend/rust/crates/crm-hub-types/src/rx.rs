//! National Prescription Portal: the prescription, its validation and its submission record.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

wire_enum! {
    /// `UnknownOutcome`: the portal did not answer; check on the portal, never send again blindly.
    pub enum HubRxStatus {
        Sending = "sending",
        Submitted = "submitted",
        Rejected = "rejected",
        UnknownOutcome = "unknown_outcome",
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubRxDiagnosis {
    /// ICD-10.
    pub code: String,
    pub name: String,
    /// Suggested `ket_luan`.
    pub conclusion: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubRxDiagnosisLine {
    pub ma_chan_doan: String,
    pub ten_chan_doan: String,
    pub ket_luan: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubRxDrugLine {
    /// At most 20 characters.
    pub ma_thuoc: String,
    pub biet_duoc: String,
    pub ten_thuoc: String,
    pub don_vi_tinh: String,
    pub so_luong: i64,
    pub cach_dung: String,
}

/// The portal's own field names (QĐ 808), except `patient_id`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubRxPayload {
    /// CRM patient of this prescription. For the CRM only: take it out before sending to the portal.
    #[serde(default)]
    pub patient_id: Option<Uuid>,
    /// `c`: ordinary prescription, the only kind supported.
    pub loai_don_thuoc: String,
    pub ma_don_thuoc: String,
    pub ho_ten_benh_nhan: String,
    /// `dd/mm/yyyy`.
    pub ngay_sinh_benh_nhan: String,
    /// 1 not known, 2 male, 3 female (not the CRM's own codes).
    pub gioi_tinh: i64,
    pub dia_chi: String,
    pub chan_doan: Vec<HubRxDiagnosisLine>,
    pub hinh_thuc_dieu_tri: i64,
    pub thong_tin_don_thuoc: Vec<HubRxDrugLine>,
    pub luu_y: String,
    pub loi_dan: String,
    /// `yyyy-mm-dd HH:MM:SS`, Vietnam time.
    pub ngay_gio_ke_don: String,
    /// Days until the follow-up visit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ngay_tai_kham: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubRxFieldError {
    /// A field of `HubRxPayload`, or of the line named by `list` and `row`.
    pub field: String,
    pub message: String,
    /// The list holding the wrong line (`chan_doan` or `thong_tin_don_thuoc`); `None` for a field of the prescription.
    pub list: Option<String>,
    /// 0-based index in `list`.
    pub row: Option<i32>,
}

/// Answered with 200 also when the prescription is not valid; `errors` is empty exactly when `valid`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubRxValidationResult {
    pub valid: bool,
    pub errors: Vec<HubRxFieldError>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubRxRecord {
    pub id: Uuid,
    pub patient_id: Option<Uuid>,
    /// `ma_don_thuoc`; one code is submitted once.
    pub code: String,
    pub patient_name: String,
    pub diagnosis_code: String,
    pub diagnosis_name: String,
    pub drug_count: i32,
    pub prescribed_at: DateTime<Utc>,
    pub status: HubRxStatus,
    /// The portal's own answer: its message, or why it refused.
    pub portal_message: Option<String>,
    pub submitted_by_name: Option<String>,
    pub created_at: DateTime<Utc>,
    pub submitted_at: Option<DateTime<Utc>>,
    pub payload: HubRxPayload,
}
