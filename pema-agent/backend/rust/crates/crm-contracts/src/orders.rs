//! Product catalog and quick orders DTOs (package U, step U5).
//!
//! Mirror 1:1 of `pema_contracts.orders`.

use std::fmt;
use std::str::FromStr;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::common::VnDatetime;
use crate::patients::Gender;

pub const PRODUCT_CODE_PATTERN: &str = r"^[A-Za-z0-9][A-Za-z0-9._-]{0,39}$";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OrderRoute {
    Prescription,
    Consultation,
    None,
    Unresolved,
}

impl OrderRoute {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Prescription => "PRESCRIPTION",
            Self::Consultation => "CONSULTATION",
            Self::None => "NONE",
            Self::Unresolved => "UNRESOLVED",
        }
    }
}

impl fmt::Display for OrderRoute {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for OrderRoute {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "PRESCRIPTION" => Ok(Self::Prescription),
            "CONSULTATION" => Ok(Self::Consultation),
            "NONE" => Ok(Self::None),
            "UNRESOLVED" => Ok(Self::Unresolved),
            other => Err(format!("unknown order route: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderStatus {
    Draft,
    Approved,
}

impl OrderStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Approved => "approved",
        }
    }
}

impl fmt::Display for OrderStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for OrderStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "draft" => Ok(Self::Draft),
            "approved" => Ok(Self::Approved),
            other => Err(format!("unknown order status: {other}")),
        }
    }
}

// --- catalog ---

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProductOut {
    pub code: String,
    pub name: String,
    pub unit: String,
    pub source_type: String,
    pub route: OrderRoute,
    pub price_vnd: i64,
    pub vat: f64,
    pub row_number: i32,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogSummaryOut {
    pub total: i64,
    pub prescription: i64,
    pub consultation: i64,
    pub unresolved: i64,
    pub source_name: Option<String>,
    pub sha256: Option<String>,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub imported_at: Option<VnDatetime>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogImportOut {
    pub total: i64,
    pub created: i64,
    pub updated: i64,
    pub unchanged: i64,
    pub deactivated: i64,
    pub sha256: String,
    pub unchanged_run: bool,
}

// --- orders ---

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderItemIn {
    pub product_code: String,
    pub quantity: i32,
    #[serde(default)]
    pub route: Option<OrderRoute>,
    #[serde(default)]
    pub route_reason: String,
    #[serde(default)]
    pub usage: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderItemOut {
    pub line_no: i32,
    pub product_code: String,
    pub name: String,
    pub source_type: String,
    pub unit: String,
    pub catalog_route: OrderRoute,
    pub route: OrderRoute,
    pub route_reason: String,
    pub quantity: i32,
    pub unit_price_vnd: i64,
    pub usage: String,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderCreate {
    pub patient_id: Uuid,
    #[serde(default)]
    pub doctor_id: Option<Uuid>,
    #[serde(default)]
    pub diagnosis: String,
    #[serde(default)]
    pub note: String,
    pub items: Vec<OrderItemIn>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderUpdate {
    pub version: i32,
    #[serde(default)]
    pub doctor_id: Option<Uuid>,
    #[serde(default)]
    pub diagnosis: String,
    #[serde(default)]
    pub note: String,
    pub items: Vec<OrderItemIn>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderApprove {
    pub version: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderSummaryOut {
    pub id: Uuid,
    pub patient_id: Uuid,
    pub patient_code: String,
    pub patient_name: String,
    pub doctor_id: Uuid,
    pub doctor_name: String,
    pub status: OrderStatus,
    pub order_date: NaiveDate,
    pub item_count: i64,
    pub total_vnd: i64,
    #[serde(default)]
    pub reviewed_by_name: Option<String>,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub reviewed_at: Option<VnDatetime>,
    #[serde(with = "crate::common::vn_datetime")]
    pub created_at: VnDatetime,
    pub version: i32,
}

/// Full order detail (flat JSON extension of [`OrderSummaryOut`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderOut {
    pub id: Uuid,
    pub patient_id: Uuid,
    pub patient_code: String,
    pub patient_name: String,
    pub doctor_id: Uuid,
    pub doctor_name: String,
    pub status: OrderStatus,
    pub order_date: NaiveDate,
    pub item_count: i64,
    pub total_vnd: i64,
    #[serde(default)]
    pub reviewed_by_name: Option<String>,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub reviewed_at: Option<VnDatetime>,
    #[serde(with = "crate::common::vn_datetime")]
    pub created_at: VnDatetime,
    pub version: i32,
    pub diagnosis: String,
    pub note: String,
    pub items: Vec<OrderItemOut>,
    pub received_vnd: i64,
    pub paid: bool,
    #[serde(default)]
    pub invoice_id: Option<Uuid>,
    pub editable: bool,
    pub unresolved_count: i64,
    pub ready_to_approve: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderPatientOut {
    pub code: String,
    pub full_name: String,
    #[serde(default)]
    pub age: Option<i32>,
    #[serde(default)]
    pub gender: Gender,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderPrintOut {
    pub order: OrderOut,
    pub patient: OrderPatientOut,
    pub prescription: Vec<OrderItemOut>,
    pub consultation: Vec<OrderItemOut>,
    pub excluded: Vec<OrderItemOut>,
    pub unresolved: Vec<OrderItemOut>,
    pub printable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovedOrderGroupOut {
    pub order_id: Uuid,
    pub order_date: NaiveDate,
    pub doctor_name: String,
    pub diagnosis: String,
    pub note: String,
    pub prescription: Vec<OrderItemOut>,
    pub consultation: Vec<OrderItemOut>,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub approved_at: Option<VnDatetime>,
}
