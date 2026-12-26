//! GHTK: configuration, fee estimate, shipments and webhook events.

use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

wire_enum! {
    pub enum HubGhtkEnvironment {
        Production = "production",
        Staging = "staging",
    }
}

wire_enum! {
    pub enum HubGhtkTransport {
        Road = "road",
        Fly = "fly",
    }
}

wire_enum! {
    /// Where our own request stands, apart from the parcel's `status_code`. `UnknownOutcome`: GHTK did not answer, so
    /// the parcel may exist; look it up, never send it again.
    pub enum HubGhtkShipmentState {
        Sending = "sending",
        UnknownOutcome = "unknown_outcome",
        Review = "review",
        Rejected = "rejected",
        Confirmed = "confirmed",
    }
}

wire_enum! {
    /// What we did with a webhook event. `Unmatched`: no shipment of ours has this label.
    pub enum HubGhtkWebhookOutcome {
        Accepted = "accepted",
        Processed = "processed",
        Stale = "stale",
        Unmatched = "unmatched",
        Ignored = "ignored",
        Failed = "failed",
    }
}

/// The clinic's sender address, used whenever a request leaves its `pick_*` fields out.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubGhtkPickup {
    pub pick_name: String,
    pub pick_tel: String,
    pub pick_address: String,
    pub pick_province: String,
    pub pick_district: String,
    pub pick_ward: String,
}

/// Secrets never come back: only whether one is stored and its masked tail.
#[derive(Clone, Serialize, Deserialize)]
pub struct HubGhtkConfig {
    pub pick_name: String,
    pub pick_tel: String,
    pub pick_address: String,
    pub pick_province: String,
    pub pick_district: String,
    pub pick_ward: String,
    pub configured: bool,
    pub environment: HubGhtkEnvironment,
    /// Shop / partner code, sent to GHTK as `X-Client-Source`.
    pub shop_code: String,
    pub token_set: bool,
    pub token_masked: Option<String>,
    /// Callback address to paste into GHTK. It carries a secret: `None` for callers who may not configure GHTK.
    pub webhook_url: Option<String>,
    /// Last time GHTK accepted the token.
    pub verified_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
}

impl fmt::Debug for HubGhtkConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HubGhtkConfig")
            .field("configured", &self.configured)
            .field("environment", &self.environment)
            .field("shop_code", &self.shop_code)
            .field("token_set", &self.token_set)
            .field(
                "webhook_url",
                &self.webhook_url.as_ref().map(|_| "[REDACTED]"),
            )
            .field("verified_at", &self.verified_at)
            .field("updated_at", &self.updated_at)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct HubGhtkConfigInput {
    pub pick_name: String,
    pub pick_tel: String,
    pub pick_address: String,
    pub pick_province: String,
    pub pick_district: String,
    pub pick_ward: String,
    pub environment: HubGhtkEnvironment,
    pub shop_code: String,
    /// Left out: keep the stored token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

impl fmt::Debug for HubGhtkConfigInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HubGhtkConfigInput")
            .field("environment", &self.environment)
            .field("shop_code", &self.shop_code)
            .field("token", &self.token.as_ref().map(|_| "[REDACTED]"))
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubGhtkEstimateInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick_province: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick_district: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick_ward: Option<String>,
    pub province: String,
    /// Left out for a two-level address (province and ward only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub district: Option<String>,
    pub ward: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Whole grams, 1 to 50000.
    pub weight_grams: i32,
    /// Declared value, the base of GHTK's insurance fee.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_vnd: Option<i64>,
    /// Default `road`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<HubGhtkTransport>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubGhtkFeeExtra {
    pub name: String,
    pub amount_vnd: i64,
}

/// GHTK's own numbers, passed on as they are: do not add `insurance_fee_vnd` or `extras` to `fee_vnd`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubGhtkEstimateResult {
    /// False: GHTK does not deliver to this address.
    pub deliverable: bool,
    pub fee_vnd: i64,
    pub insurance_fee_vnd: i64,
    pub extras: Vec<HubGhtkFeeExtra>,
    pub transport: HubGhtkTransport,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubGhtkShipmentEvent {
    pub at: DateTime<Utc>,
    /// `create`, `cancel`, `refresh` or `webhook`.
    pub source: String,
    pub status_code: Option<i32>,
    pub status_text: String,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubGhtkShipment {
    pub id: Uuid,
    /// Our own order code, unique per shop.
    pub partner_id: String,
    /// GHTK's label (`S1.A1.17373471`); `None` until GHTK confirmed the shipment.
    pub tracking_code: Option<String>,
    pub state: HubGhtkShipmentState,
    /// GHTK's status number (-1 cancelled, 1 waiting, 2 accepted, 3 picked up, 4 delivering, 5 delivered, 6 settled...).
    pub status_code: Option<i32>,
    /// Vietnamese wording of `state` and `status_code`, ready to show.
    pub status_text: String,
    /// CRM order and patient this parcel belongs to.
    pub order_id: Option<Uuid>,
    pub patient_id: Option<Uuid>,
    pub recipient_name: String,
    pub recipient_tel: String,
    pub recipient_address: String,
    pub weight_grams: i32,
    pub cod_vnd: i64,
    pub value_vnd: i64,
    /// Final fee when GHTK has said it, otherwise the fee answered at creation.
    pub fee_vnd: Option<i64>,
    pub insurance_fee_vnd: Option<i64>,
    pub transport: HubGhtkTransport,
    pub note: String,
    pub cancellable: bool,
    pub error: Option<String>,
    pub estimated_pick_at: Option<DateTime<Utc>>,
    pub estimated_deliver_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Last time the status was read from GHTK.
    pub synced_at: Option<DateTime<Utc>>,
    /// Oldest first.
    pub history: Vec<HubGhtkShipmentEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubGhtkProductInput {
    pub name: String,
    pub quantity: i32,
    /// Whole grams of ONE unit.
    pub weight_grams: i32,
    /// Price of ONE unit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_vnd: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product_code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubGhtkCreateShipmentInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick_tel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick_province: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick_district: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick_ward: Option<String>,
    /// Our own order code. One code is one parcel: keep it when the same form is sent again, so a double click or a
    /// lost answer can never create a second shipment.
    pub partner_id: String,
    #[serde(default)]
    pub order_id: Option<Uuid>,
    #[serde(default)]
    pub patient_id: Option<Uuid>,
    pub recipient_name: String,
    pub recipient_tel: String,
    pub province: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub district: Option<String>,
    pub ward: String,
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub street: Option<String>,
    /// GHTK needs a street or a hamlet; the server sends "Khác" when both are missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hamlet: Option<String>,
    pub products: Vec<HubGhtkProductInput>,
    /// Cash to collect; 0 when already paid.
    pub cod_vnd: i64,
    /// Declared value for insurance.
    pub value_vnd: i64,
    /// True: the clinic pays the fee. False: GHTK collects it from the recipient on top of `cod_vnd`.
    pub shop_pays_fee: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<HubGhtkTransport>,
    /// `cod`: GHTK picks up. `post`: the clinic brings it to a post office. Default `cod`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick_option: Option<String>,
    /// `YYYY-MM-DD`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick_date: Option<String>,
    /// 1 morning, 2 afternoon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick_shift: Option<i32>,
    /// At most 120 characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubGhtkWebhookEvent {
    pub id: Uuid,
    pub received_at: DateTime<Utc>,
    /// GHTK's `action_time`.
    pub event_at: Option<DateTime<Utc>>,
    pub tracking_code: String,
    pub partner_id: Option<String>,
    pub status_code: i32,
    pub status_text: String,
    pub reason_code: Option<String>,
    pub reason: Option<String>,
    pub fee_vnd: Option<i64>,
    pub cod_vnd: Option<i64>,
    pub weight_grams: Option<i32>,
    pub outcome: HubGhtkWebhookOutcome,
    /// How many more times GHTK sent the same event.
    pub duplicates: i32,
    pub error: Option<String>,
}
