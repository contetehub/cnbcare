//! MISA AMIS Kế toán: configuration, sales vouchers and reconciliation.

use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

wire_enum! {
    pub enum HubMisaMode {
        Sandbox = "sandbox",
        Production = "production",
    }
}

wire_enum! {
    pub enum HubMisaConnectionStatus {
        NotConfigured = "not_configured",
        Unverified = "unverified",
        Connected = "connected",
        Expired = "expired",
        Error = "error",
    }
}

wire_enum! {
    /// `UnknownOutcome`: MISA did not answer; reconcile first, never send again blindly.
    pub enum HubMisaVoucherStatus {
        Pending = "pending",
        Synced = "synced",
        Failed = "failed",
        UnknownOutcome = "unknown_outcome",
    }
}

wire_enum! {
    pub enum HubMisaReconcileStatus {
        Matched = "matched",
        Missing = "missing",
        Mismatch = "mismatch",
        Failed = "failed",
        UnknownOutcome = "unknown_outcome",
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubMisaConfig {
    pub configured: bool,
    pub mode: HubMisaMode,
    pub client_id_set: bool,
    pub client_id_masked: Option<String>,
    pub access_code_set: bool,
    pub org_company_code: String,
    pub branch_id: Option<String>,
    pub stock_id: Option<String>,
    pub status: HubMisaConnectionStatus,
    pub token_expires_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub updated_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct HubMisaConfigInput {
    pub mode: HubMisaMode,
    /// Left out: keep the stored one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// Left out: keep the stored one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_code: Option<String>,
    pub org_company_code: String,
    #[serde(default)]
    pub branch_id: Option<String>,
    #[serde(default)]
    pub stock_id: Option<String>,
}

impl fmt::Debug for HubMisaConfigInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HubMisaConfigInput")
            .field("mode", &self.mode)
            .field("client_id", &self.client_id.as_ref().map(|_| "[REDACTED]"))
            .field(
                "access_code",
                &self.access_code.as_ref().map(|_| "[REDACTED]"),
            )
            .field("org_company_code", &self.org_company_code)
            .field("branch_id", &self.branch_id)
            .field("stock_id", &self.stock_id)
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubMisaVoucherLine {
    pub product_code: String,
    pub name: String,
    pub unit: String,
    /// `None`: this product has no matching item in MISA yet.
    pub inventory_item_id: Option<String>,
    pub quantity: f64,
    pub unit_price_vnd: i64,
    pub amount_vnd: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubMisaVoucher {
    /// Also MISA's `org_refid`.
    pub id: Uuid,
    /// Voucher number we send, MISA's `org_refno`.
    pub ref_no: String,
    /// Voucher number in MISA's books, once it has one.
    pub misa_ref_no: Option<String>,
    pub order_id: Uuid,
    pub patient_id: Option<Uuid>,
    pub patient_code: Option<String>,
    pub patient_name: Option<String>,
    /// MISA's `account_object_code`.
    pub customer_code: Option<String>,
    pub status: HubMisaVoucherStatus,
    pub total_vnd: i64,
    pub received_vnd: i64,
    pub lines: Vec<HubMisaVoucherLine>,
    pub error: Option<String>,
    pub attempts: i32,
    pub created_at: DateTime<Utc>,
    pub synced_at: Option<DateTime<Utc>>,
}

/// One CRM order is one voucher: sending it again returns the same voucher, or retries one that `failed`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubMisaSyncInput {
    pub order_id: Uuid,
    /// MISA's `account_object_code`; left out: the patient's code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubMisaReconcileRow {
    pub order_id: Uuid,
    /// `YYYY-MM-DD`.
    pub order_date: String,
    pub patient_code: String,
    pub patient_name: String,
    pub order_total_vnd: i64,
    /// `None` when `status` is `missing`: the order has no voucher.
    pub voucher_id: Option<Uuid>,
    pub voucher_ref_no: Option<String>,
    pub voucher_total_vnd: Option<i64>,
    /// `order_total_vnd` minus `voucher_total_vnd` (0 when there is no voucher).
    pub difference_vnd: i64,
    pub status: HubMisaReconcileStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubMisaReconcileReport {
    pub generated_at: DateTime<Utc>,
    /// Order dates covered, `YYYY-MM-DD`, both inclusive.
    pub from_date: String,
    pub to_date: String,
    pub order_count: i32,
    pub order_total_vnd: i64,
    /// Vouchers MISA accepted.
    pub voucher_count: i32,
    pub voucher_total_vnd: i64,
    pub difference_vnd: i64,
    pub matched_count: i32,
    /// Rows whose `status` is not `matched`.
    pub issue_count: i32,
    pub rows: Vec<HubMisaReconcileRow>,
}
