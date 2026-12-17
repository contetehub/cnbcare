//! Finance PB02 DTOs (package U, step U6): performed procedures, commission rows, invoices,
//! receipts, notifications, and monthly periods.
//!
//! Mirror 1:1 of `pema_contracts.finance`.

use std::fmt;
use std::str::FromStr;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::catalog::ServiceBasis;
use crate::common::VnDatetime;

pub const MONTH_PATTERN: &str = r"^\d{4}-(0[1-9]|1[0-2])$";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinanceScope {
    Clinic,
    Own,
}

impl FinanceScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Clinic => "clinic",
            Self::Own => "own",
        }
    }
}

impl fmt::Display for FinanceScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for FinanceScope {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "clinic" => Ok(Self::Clinic),
            "own" => Ok(Self::Own),
            other => Err(format!("unknown finance scope: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryStatus {
    Pending,
    Approved,
    Void,
}

impl EntryStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Void => "void",
        }
    }
}

impl fmt::Display for EntryStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EntryStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "pending" => Ok(Self::Pending),
            "approved" => Ok(Self::Approved),
            "void" => Ok(Self::Void),
            other => Err(format!("unknown entry status: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeriodStatus {
    Open,
    Closed,
    Paid,
}

impl PeriodStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
            Self::Paid => "paid",
        }
    }
}

impl fmt::Display for PeriodStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PeriodStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "open" => Ok(Self::Open),
            "closed" => Ok(Self::Closed),
            "paid" => Ok(Self::Paid),
            other => Err(format!("unknown period status: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentMethod {
    Cash,
    Transfer,
}

impl PaymentMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cash => "cash",
            Self::Transfer => "transfer",
        }
    }
}

impl fmt::Display for PaymentMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PaymentMethod {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "cash" => Ok(Self::Cash),
            "transfer" => Ok(Self::Transfer),
            other => Err(format!("unknown payment method: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvoiceSource {
    Finance,
    Order,
}

impl InvoiceSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Finance => "finance",
            Self::Order => "order",
        }
    }
}

impl fmt::Display for InvoiceSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for InvoiceSource {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "finance" => Ok(Self::Finance),
            "order" => Ok(Self::Order),
            other => Err(format!("unknown invoice source: {other}")),
        }
    }
}

// --- overview ---

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinanceSummaryOut {
    pub revenue_vnd: i64,
    pub fee_vnd: i64,
    pub pending_vnd: i64,
    #[serde(default)]
    pub collected_vnd: Option<i64>,
    #[serde(default)]
    pub debt_vnd: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinancePeriodOut {
    pub month: String,
    pub status: PeriodStatus,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub closed_at: Option<VnDatetime>,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub paid_at: Option<VnDatetime>,
    #[serde(default)]
    pub reference: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinanceTeamOut {
    pub doctor_id: Uuid,
    pub doctor_name: String,
    pub entry_count: i64,
    pub revenue_vnd: i64,
    pub fee_vnd: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinanceOverviewOut {
    pub month: String,
    pub today: NaiveDate,
    pub scope: FinanceScope,
    pub summary: FinanceSummaryOut,
    pub period: FinancePeriodOut,
    pub team: Vec<FinanceTeamOut>,
    pub pending_entries: i64,
}

// --- entries ---

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinanceRowOut {
    pub entry_id: Uuid,
    pub date: NaiveDate,
    pub patient_code: String,
    pub service_name: String,
    pub doctor_id: Uuid,
    pub doctor_name: String,
    pub status: EntryStatus,
    pub basis: ServiceBasis,
    pub base_vnd: i64,
    pub rate_bp: i32,
    pub share_bp: i32,
    pub revenue_vnd: i64,
    pub fee_vnd: i64,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinanceDoctorOut {
    pub id: Uuid,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinanceEntriesOut {
    pub month: String,
    pub today: NaiveDate,
    pub scope: FinanceScope,
    pub period: FinancePeriodOut,
    pub rows: Vec<FinanceRowOut>,
    pub doctors: Vec<FinanceDoctorOut>,
    pub can_write: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntryPersonIn {
    pub doctor_id: Uuid,
    pub share_bp: i32,
    pub rate_bp: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntryCreate {
    pub patient_id: Uuid,
    pub service_id: Uuid,
    pub entry_date: NaiveDate,
    pub list_vnd: i64,
    #[serde(default)]
    pub discount_vnd: i64,
    #[serde(default)]
    pub invoice_id: Option<Uuid>,
    pub note: String,
    pub people: Vec<EntryPersonIn>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryPersonOut {
    pub doctor_id: Uuid,
    pub doctor_name: String,
    pub share_bp: i32,
    pub rate_bp: i32,
    pub revenue_vnd: i64,
    pub fee_vnd: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryOut {
    pub id: Uuid,
    pub entry_date: NaiveDate,
    pub patient_id: Uuid,
    pub patient_code: String,
    pub service_id: Uuid,
    pub service_name: String,
    pub terms_version: i32,
    pub basis: ServiceBasis,
    pub invoice_id: Uuid,
    pub invoice_number: String,
    pub owns_invoice: bool,
    pub list_vnd: i64,
    pub discount_vnd: i64,
    pub net_vnd: i64,
    pub status: EntryStatus,
    pub note: String,
    #[serde(default)]
    pub void_reason: Option<String>,
    pub people: Vec<EntryPersonOut>,
    pub version: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntryVoid {
    pub reason: String,
}

// --- invoices and receipts ---

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceOut {
    pub id: Uuid,
    pub number: String,
    pub patient_id: Uuid,
    pub patient_code: String,
    pub patient_name: String,
    pub source: InvoiceSource,
    #[serde(default)]
    pub order_id: Option<Uuid>,
    pub invoice_date: NaiveDate,
    pub amount_vnd: i64,
    pub received_vnd: i64,
    pub due_vnd: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvoiceFromOrder {
    pub order_id: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillableOrderOut {
    pub order_id: Uuid,
    pub patient_id: Uuid,
    pub patient_code: String,
    pub patient_name: String,
    pub status: String,
    pub order_date: NaiveDate,
    pub total_vnd: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaymentCreate {
    pub id: String,
    pub invoice_id: Uuid,
    pub amount_vnd: i64,
    pub method: PaymentMethod,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentOut {
    pub id: Uuid,
    pub key: String,
    pub invoice_id: Uuid,
    pub invoice_number: String,
    pub patient_code: String,
    pub amount_vnd: i64,
    pub method: PaymentMethod,
    pub paid_on: NaiveDate,
    #[serde(with = "crate::common::vn_datetime")]
    pub created_at: VnDatetime,
    #[serde(default)]
    pub replayed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationOut {
    pub id: Uuid,
    pub payment_id: Uuid,
    pub invoice_id: Uuid,
    pub title: String,
    pub body: String,
    pub amount_vnd: i64,
    #[serde(with = "crate::common::vn_datetime")]
    pub created_at: VnDatetime,
    pub read: bool,
}

// --- periods ---

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeriodRowOut {
    pub month: String,
    pub status: PeriodStatus,
    pub entry_count: i64,
    pub pending_count: i64,
    pub closable: bool,
    #[serde(default)]
    pub blocker: Option<String>,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub closed_at: Option<VnDatetime>,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub paid_at: Option<VnDatetime>,
    #[serde(default)]
    pub reference: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeriodListOut {
    pub today: NaiveDate,
    pub items: Vec<PeriodRowOut>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeriodPay {
    pub reference: String,
}
