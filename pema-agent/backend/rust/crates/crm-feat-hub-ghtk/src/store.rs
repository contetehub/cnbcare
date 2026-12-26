//! PostgreSQL runtime queries for `clinic.hub_ghtk_config`, `clinic.hub_ghtk_shipment`, and
//! `clinic.hub_ghtk_webhook_event`.

use chrono::{DateTime, Utc};
use crm_contracts::common::JsonObject;
use crm_contracts::errors::DomainError;
use crm_contracts::ActionContext;
use crm_db_core::{audit, load_patient_tx, map_db_err, require_patient_access, ClinicDb};
use crm_hub_types::{
    HubGhtkEnvironment, HubGhtkPickup, HubGhtkShipment, HubGhtkShipmentEvent,
    HubGhtkShipmentState, HubGhtkTransport, HubGhtkWebhookEvent, HubGhtkWebhookOutcome, HubList,
};
use rand::rngs::OsRng;
use rand::RngCore;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::{FromRow, PgPool, Row};
use uuid::Uuid;

use crate::error::HubResult;
use crate::model::{self, CheckedCreate, ParsedWebhook};

pub const LIST_LIMIT: i64 = 200;

const CONFIG_COLUMNS: &str = "environment, shop_code, token_cipher, token_masked, \
    webhook_secret, pick_name, pick_tel, pick_address, pick_province, pick_district, pick_ward, \
    verified_at, updated_at";

const SHIPMENT_COLUMNS: &str = "id, partner_id, tracking_code, state, status_code, \
    status_text, order_id, patient_id, recipient_name, recipient_tel, recipient_address, \
    weight_grams, cod_vnd, value_vnd, fee_vnd, insurance_fee_vnd, transport, note, \
    cancellable, error, estimated_pick_at, estimated_deliver_at, history_json, created_at, \
    updated_at, synced_at";

const WEBHOOK_COLUMNS: &str = "id, received_at, event_at, tracking_code, partner_id, \
    status_code, status_text, reason_code, reason, fee_vnd, cod_vnd, weight_grams, outcome, \
    duplicates, error";

#[derive(Debug, Clone)]
pub struct ConfigRow {
    pub environment: String,
    pub shop_code: String,
    pub token_cipher: Option<String>,
    pub token_masked: Option<String>,
    pub webhook_secret: Option<String>,
    pub pick_name: String,
    pub pick_tel: String,
    pub pick_address: String,
    pub pick_province: String,
    pub pick_district: String,
    pub pick_ward: String,
    pub verified_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
}

impl<'r> FromRow<'r, PgRow> for ConfigRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            environment: row.try_get("environment")?,
            shop_code: row.try_get("shop_code")?,
            token_cipher: row.try_get("token_cipher")?,
            token_masked: row.try_get("token_masked")?,
            webhook_secret: row.try_get("webhook_secret")?,
            pick_name: row.try_get("pick_name")?,
            pick_tel: row.try_get("pick_tel")?,
            pick_address: row.try_get("pick_address")?,
            pick_province: row.try_get("pick_province")?,
            pick_district: row.try_get("pick_district")?,
            pick_ward: row.try_get("pick_ward")?,
            verified_at: row.try_get("verified_at")?,
            updated_at: row.try_get("updated_at")?,
        })
    }
}

impl ConfigRow {
    pub fn environment_enum(&self) -> HubGhtkEnvironment {
        HubGhtkEnvironment::parse(&self.environment).unwrap_or(HubGhtkEnvironment::Staging)
    }

    pub fn pickup(&self) -> HubGhtkPickup {
        HubGhtkPickup {
            pick_name: self.pick_name.clone(),
            pick_tel: self.pick_tel.clone(),
            pick_address: self.pick_address.clone(),
            pick_province: self.pick_province.clone(),
            pick_district: self.pick_district.clone(),
            pick_ward: self.pick_ward.clone(),
        }
    }
}

pub struct SaveConfigParams {
    pub environment: HubGhtkEnvironment,
    pub shop_code: String,
    pub token_cipher: Option<String>,
    pub token_masked: Option<String>,
    pub webhook_secret: String,
    pub pick_name: String,
    pub pick_tel: String,
    pub pick_address: String,
    pub pick_province: String,
    pub pick_district: String,
    pub pick_ward: String,
    pub verified_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct ShipmentRow {
    pub id: Uuid,
    pub partner_id: String,
    pub tracking_code: Option<String>,
    pub state: String,
    pub status_code: Option<i32>,
    pub status_text: String,
    pub order_id: Option<Uuid>,
    pub patient_id: Option<Uuid>,
    pub recipient_name: String,
    pub recipient_tel: String,
    pub recipient_address: String,
    pub weight_grams: i32,
    pub cod_vnd: i64,
    pub value_vnd: i64,
    pub fee_vnd: Option<i64>,
    pub insurance_fee_vnd: Option<i64>,
    pub transport: String,
    pub note: String,
    pub cancellable: bool,
    pub error: Option<String>,
    pub estimated_pick_at: Option<DateTime<Utc>>,
    pub estimated_deliver_at: Option<DateTime<Utc>>,
    pub history_json: Json<Value>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub synced_at: Option<DateTime<Utc>>,
}

impl<'r> FromRow<'r, PgRow> for ShipmentRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            partner_id: row.try_get("partner_id")?,
            tracking_code: row.try_get("tracking_code")?,
            state: row.try_get("state")?,
            status_code: row.try_get("status_code")?,
            status_text: row.try_get("status_text")?,
            order_id: row.try_get("order_id")?,
            patient_id: row.try_get("patient_id")?,
            recipient_name: row.try_get("recipient_name")?,
            recipient_tel: row.try_get("recipient_tel")?,
            recipient_address: row.try_get("recipient_address")?,
            weight_grams: row.try_get("weight_grams")?,
            cod_vnd: row.try_get("cod_vnd")?,
            value_vnd: row.try_get("value_vnd")?,
            fee_vnd: row.try_get("fee_vnd")?,
            insurance_fee_vnd: row.try_get("insurance_fee_vnd")?,
            transport: row.try_get("transport")?,
            note: row.try_get("note")?,
            cancellable: row.try_get("cancellable")?,
            error: row.try_get("error")?,
            estimated_pick_at: row.try_get("estimated_pick_at")?,
            estimated_deliver_at: row.try_get("estimated_deliver_at")?,
            history_json: row.try_get("history_json")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
            synced_at: row.try_get("synced_at")?,
        })
    }
}

impl ShipmentRow {
    pub fn state_enum(&self) -> HubGhtkShipmentState {
        HubGhtkShipmentState::parse(&self.state).unwrap_or(HubGhtkShipmentState::Review)
    }

    pub fn history(&self) -> Vec<HubGhtkShipmentEvent> {
        serde_json::from_value(self.history_json.0.clone()).unwrap_or_default()
    }

    pub fn into_shipment(self) -> HubResult<HubGhtkShipment> {
        let state = self.state_enum();
        let transport =
            HubGhtkTransport::parse(&self.transport).unwrap_or(HubGhtkTransport::Road);
        let history = self.history();
        let status_text = if self.status_text.trim().is_empty() {
            model::shipment_status_text(state, self.status_code)
        } else {
            self.status_text
        };

        Ok(HubGhtkShipment {
            id: self.id,
            partner_id: self.partner_id,
            tracking_code: self.tracking_code,
            state,
            status_code: self.status_code,
            status_text,
            order_id: self.order_id,
            patient_id: self.patient_id,
            recipient_name: self.recipient_name,
            recipient_tel: self.recipient_tel,
            recipient_address: self.recipient_address,
            weight_grams: self.weight_grams,
            cod_vnd: self.cod_vnd,
            value_vnd: self.value_vnd,
            fee_vnd: self.fee_vnd,
            insurance_fee_vnd: self.insurance_fee_vnd,
            transport,
            note: self.note,
            cancellable: self.cancellable,
            error: self.error,
            estimated_pick_at: self.estimated_pick_at,
            estimated_deliver_at: self.estimated_deliver_at,
            created_at: self.created_at,
            updated_at: self.updated_at,
            synced_at: self.synced_at,
            history,
        })
    }
}

#[derive(Debug)]
struct WebhookEventRow {
    id: Uuid,
    received_at: DateTime<Utc>,
    event_at: Option<DateTime<Utc>>,
    tracking_code: String,
    partner_id: Option<String>,
    status_code: i32,
    status_text: String,
    reason_code: Option<String>,
    reason: Option<String>,
    fee_vnd: Option<i64>,
    cod_vnd: Option<i64>,
    weight_grams: Option<i32>,
    outcome: String,
    duplicates: i32,
    error: Option<String>,
}

impl<'r> FromRow<'r, PgRow> for WebhookEventRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            received_at: row.try_get("received_at")?,
            event_at: row.try_get("event_at")?,
            tracking_code: row.try_get("tracking_code")?,
            partner_id: row.try_get("partner_id")?,
            status_code: row.try_get("status_code")?,
            status_text: row.try_get("status_text")?,
            reason_code: row.try_get("reason_code")?,
            reason: row.try_get("reason")?,
            fee_vnd: row.try_get("fee_vnd")?,
            cod_vnd: row.try_get("cod_vnd")?,
            weight_grams: row.try_get("weight_grams")?,
            outcome: row.try_get("outcome")?,
            duplicates: row.try_get("duplicates")?,
            error: row.try_get("error")?,
        })
    }
}

impl WebhookEventRow {
    fn into_event(self) -> HubGhtkWebhookEvent {
        let outcome =
            HubGhtkWebhookOutcome::parse(&self.outcome).unwrap_or(HubGhtkWebhookOutcome::Accepted);
        let status_text = if self.status_text.trim().is_empty() {
            model::status_text(self.status_code)
        } else {
            self.status_text
        };
        HubGhtkWebhookEvent {
            id: self.id,
            received_at: self.received_at,
            event_at: self.event_at,
            tracking_code: self.tracking_code,
            partner_id: self.partner_id,
            status_code: self.status_code,
            status_text,
            reason_code: self.reason_code,
            reason: self.reason,
            fee_vnd: self.fee_vnd,
            cod_vnd: self.cod_vnd,
            weight_grams: self.weight_grams,
            outcome,
            duplicates: self.duplicates,
            error: self.error,
        }
    }
}

/// Generate a 32-byte random hex secret for the clinic's GHTK webhook callback URL.
pub fn new_webhook_secret() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

pub async fn load_config(pool: &PgPool, clinic_id: Uuid) -> HubResult<Option<ConfigRow>> {
    let row: Option<ConfigRow> = sqlx::query_as(&format!(
        "SELECT {CONFIG_COLUMNS} FROM clinic.hub_ghtk_config WHERE clinic_id = $1"
    ))
    .bind(clinic_id)
    .fetch_optional(pool)
    .await
    .map_err(map_db_err)?;
    Ok(row)
}

/// Ensure a row exists with a non-empty `webhook_secret` without disturbing existing credentials.
pub async fn ensure_webhook_secret(pool: &PgPool, clinic_id: Uuid) -> HubResult<ConfigRow> {
    let candidate = new_webhook_secret();
    let row: ConfigRow = sqlx::query_as(&format!(
        "INSERT INTO clinic.hub_ghtk_config (clinic_id, webhook_secret)
         VALUES ($1, $2)
         ON CONFLICT (clinic_id) DO UPDATE
         SET webhook_secret = COALESCE(
             NULLIF(clinic.hub_ghtk_config.webhook_secret, ''),
             EXCLUDED.webhook_secret
         )
         RETURNING {CONFIG_COLUMNS}"
    ))
    .bind(clinic_id)
    .bind(candidate)
    .fetch_one(pool)
    .await
    .map_err(map_db_err)?;
    Ok(row)
}

pub async fn save_config(
    pool: &PgPool,
    ctx: &ActionContext,
    params: SaveConfigParams,
) -> HubResult<ConfigRow> {
    let db = ClinicDb::new(pool.clone(), ctx.clinic_id);
    let mut tx = db.begin().await?;

    let row: ConfigRow = sqlx::query_as(&format!(
        "INSERT INTO clinic.hub_ghtk_config (
             clinic_id, environment, shop_code, token_cipher, token_masked, webhook_secret,
             pick_name, pick_tel, pick_address, pick_province, pick_district, pick_ward,
             verified_at, updated_at
         )
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, now())
         ON CONFLICT (clinic_id) DO UPDATE
         SET environment = EXCLUDED.environment,
             shop_code = EXCLUDED.shop_code,
             token_cipher = EXCLUDED.token_cipher,
             token_masked = EXCLUDED.token_masked,
             webhook_secret = COALESCE(
                 NULLIF(clinic.hub_ghtk_config.webhook_secret, ''),
                 EXCLUDED.webhook_secret
             ),
             pick_name = EXCLUDED.pick_name,
             pick_tel = EXCLUDED.pick_tel,
             pick_address = EXCLUDED.pick_address,
             pick_province = EXCLUDED.pick_province,
             pick_district = EXCLUDED.pick_district,
             pick_ward = EXCLUDED.pick_ward,
             verified_at = EXCLUDED.verified_at,
             updated_at = now()
         RETURNING {CONFIG_COLUMNS}"
    ))
    .bind(ctx.clinic_id)
    .bind(params.environment.as_str())
    .bind(&params.shop_code)
    .bind(&params.token_cipher)
    .bind(&params.token_masked)
    .bind(&params.webhook_secret)
    .bind(&params.pick_name)
    .bind(&params.pick_tel)
    .bind(&params.pick_address)
    .bind(&params.pick_province)
    .bind(&params.pick_district)
    .bind(&params.pick_ward)
    .bind(params.verified_at)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let mut details = JsonObject::new();
    details.insert("environment".to_string(), json!(params.environment.as_str()));
    details.insert("shop_code".to_string(), json!(params.shop_code));
    details.insert("token_set".to_string(), json!(params.token_cipher.is_some()));
    audit::record(
        &mut tx,
        ctx,
        "hub_ghtk.config.save",
        "hub_ghtk_config",
        Some(&ctx.clinic_id.to_string()),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    Ok(row)
}

pub async fn list_shipments(
    pool: &PgPool,
    clinic_id: Uuid,
    limit: i64,
) -> HubResult<HubList<HubGhtkShipment>> {
    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM clinic.hub_ghtk_shipment WHERE clinic_id = $1",
    )
    .bind(clinic_id)
    .fetch_one(pool)
    .await
    .map_err(map_db_err)?;

    let rows: Vec<ShipmentRow> = sqlx::query_as(&format!(
        "SELECT {SHIPMENT_COLUMNS}
         FROM clinic.hub_ghtk_shipment
         WHERE clinic_id = $1
         ORDER BY created_at DESC, id DESC
         LIMIT $2"
    ))
    .bind(clinic_id)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(map_db_err)?;

    let items = rows
        .into_iter()
        .map(ShipmentRow::into_shipment)
        .collect::<HubResult<Vec<_>>>()?;
    Ok(HubList { items, total })
}

/// Find a shipment matching either `tracking_code` or `partner_id`.
pub async fn find_shipment_by_code(
    pool: &PgPool,
    clinic_id: Uuid,
    code: &str,
) -> HubResult<Option<ShipmentRow>> {
    let row: Option<ShipmentRow> = sqlx::query_as(&format!(
        "SELECT {SHIPMENT_COLUMNS}
         FROM clinic.hub_ghtk_shipment
         WHERE clinic_id = $1 AND (tracking_code = $2 OR partner_id = $2)
         ORDER BY CASE WHEN tracking_code = $2 THEN 0 ELSE 1 END, created_at DESC
         LIMIT 1"
    ))
    .bind(clinic_id)
    .bind(code)
    .fetch_optional(pool)
    .await
    .map_err(map_db_err)?;
    Ok(row)
}

pub enum ClaimResult {
    /// This request owns the `partner_id` in state `sending` and must dispatch it.
    Mine { row: ShipmentRow, was_retry: bool },
    /// An active/settled shipment already exists for this `partner_id`; never send again.
    Existing(ShipmentRow),
}

/// Atomically claim `partner_id` in state `sending` before contacting GHTK.
pub async fn claim_shipment(
    pool: &PgPool,
    ctx: &ActionContext,
    checked: &CheckedCreate,
) -> HubResult<ClaimResult> {
    let db = ClinicDb::new(pool.clone(), ctx.clinic_id);
    let mut tx = db.begin().await?;

    if let Some(patient_id) = checked.patient_id {
        load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
        require_patient_access(&mut *tx, ctx, patient_id).await?;
    }

    let initial_status_text = model::shipment_status_text(HubGhtkShipmentState::Sending, None);

    let inserted: Option<ShipmentRow> = sqlx::query_as(&format!(
        "INSERT INTO clinic.hub_ghtk_shipment (
             clinic_id, partner_id, state, status_text, order_id, patient_id,
             recipient_name, recipient_tel, recipient_address, province, district, ward,
             weight_grams, cod_vnd, value_vnd, transport, shop_pays_fee, pick_option,
             pick_date, pick_shift, products_json, note, cancellable, history_json
         )
         VALUES (
             $1, $2, 'sending', $3, $4, $5,
             $6, $7, $8, $9, $10, $11,
             $12, $13, $14, $15, $16, $17,
             $18, $19, $20, $21, false, '[]'::jsonb
         )
         ON CONFLICT (partner_id) DO NOTHING
         RETURNING {SHIPMENT_COLUMNS}"
    ))
    .bind(ctx.clinic_id)
    .bind(&checked.partner_id)
    .bind(&initial_status_text)
    .bind(checked.order_id)
    .bind(checked.patient_id)
    .bind(&checked.recipient_name)
    .bind(&checked.recipient_tel)
    .bind(&checked.recipient_address)
    .bind(&checked.province)
    .bind(&checked.district)
    .bind(&checked.ward)
    .bind(checked.weight_grams)
    .bind(checked.cod_vnd)
    .bind(checked.value_vnd)
    .bind(checked.transport.as_str())
    .bind(checked.shop_pays_fee)
    .bind(&checked.pick_option)
    .bind(&checked.pick_date)
    .bind(checked.pick_shift)
    .bind(Json(&checked.products_json))
    .bind(&checked.note)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    if let Some(row) = inserted {
        let mut details = JsonObject::new();
        details.insert("partner_id".to_string(), json!(checked.partner_id));
        details.insert("order_id".to_string(), json!(checked.order_id));
        details.insert("patient_id".to_string(), json!(checked.patient_id));
        details.insert("weight_grams".to_string(), json!(checked.weight_grams));
        details.insert("cod_vnd".to_string(), json!(checked.cod_vnd));
        audit::record(
            &mut tx,
            ctx,
            "hub_ghtk.shipment.create",
            "hub_ghtk_shipment",
            Some(&row.id.to_string()),
            Some(details),
        )
        .await?;
        tx.commit().await.map_err(map_db_err)?;
        return Ok(ClaimResult::Mine {
            row,
            was_retry: false,
        });
    }

    let existing: ShipmentRow = sqlx::query_as(&format!(
        "SELECT {SHIPMENT_COLUMNS}
         FROM clinic.hub_ghtk_shipment
         WHERE clinic_id = $1 AND partner_id = $2
         FOR UPDATE"
    ))
    .bind(ctx.clinic_id)
    .bind(&checked.partner_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?
    .ok_or_else(|| DomainError::invalid_state("Mã đơn hàng này đã được sử dụng."))?;

    if existing.state_enum() != HubGhtkShipmentState::Rejected {
        tx.commit().await.map_err(map_db_err)?;
        return Ok(ClaimResult::Existing(existing));
    }

    let updated: ShipmentRow = sqlx::query_as(&format!(
        "UPDATE clinic.hub_ghtk_shipment
         SET state = 'sending',
             status_code = NULL,
             status_text = $3,
             order_id = $4,
             patient_id = $5,
             recipient_name = $6,
             recipient_tel = $7,
             recipient_address = $8,
             province = $9,
             district = $10,
             ward = $11,
             weight_grams = $12,
             cod_vnd = $13,
             value_vnd = $14,
             transport = $15,
             shop_pays_fee = $16,
             pick_option = $17,
             pick_date = $18,
             pick_shift = $19,
             products_json = $20,
             note = $21,
             cancellable = false,
             error = NULL,
             updated_at = now()
         WHERE clinic_id = $1 AND id = $2
         RETURNING {SHIPMENT_COLUMNS}"
    ))
    .bind(ctx.clinic_id)
    .bind(existing.id)
    .bind(&initial_status_text)
    .bind(checked.order_id)
    .bind(checked.patient_id)
    .bind(&checked.recipient_name)
    .bind(&checked.recipient_tel)
    .bind(&checked.recipient_address)
    .bind(&checked.province)
    .bind(&checked.district)
    .bind(&checked.ward)
    .bind(checked.weight_grams)
    .bind(checked.cod_vnd)
    .bind(checked.value_vnd)
    .bind(checked.transport.as_str())
    .bind(checked.shop_pays_fee)
    .bind(&checked.pick_option)
    .bind(&checked.pick_date)
    .bind(checked.pick_shift)
    .bind(Json(&checked.products_json))
    .bind(&checked.note)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let mut details = JsonObject::new();
    details.insert("partner_id".to_string(), json!(checked.partner_id));
    details.insert("retry".to_string(), json!(true));
    audit::record(
        &mut tx,
        ctx,
        "hub_ghtk.shipment.create",
        "hub_ghtk_shipment",
        Some(&updated.id.to_string()),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    Ok(ClaimResult::Mine {
        row: updated,
        was_retry: true,
    })
}

pub struct FinalizeCreatedParams {
    pub tracking_code: String,
    pub status_code: Option<i32>,
    pub fee_vnd: Option<i64>,
    pub insurance_fee_vnd: Option<i64>,
    pub estimated_pick_at: Option<DateTime<Utc>>,
    pub estimated_deliver_at: Option<DateTime<Utc>>,
    pub reason: Option<String>,
}

pub async fn finalize_shipment_created(
    pool: &PgPool,
    clinic_id: Uuid,
    row: &ShipmentRow,
    params: FinalizeCreatedParams,
) -> HubResult<ShipmentRow> {
    let state = HubGhtkShipmentState::Confirmed;
    let status_text = model::shipment_status_text(state, params.status_code);
    let cancellable = model::is_cancellable(state, params.status_code);
    let mut history = row.history();
    model::append_history(
        &mut history,
        HubGhtkShipmentEvent {
            at: Utc::now(),
            source: "create".to_string(),
            status_code: params.status_code,
            status_text: status_text.clone(),
            reason: params.reason,
        },
    );

    let updated: ShipmentRow = sqlx::query_as(&format!(
        "UPDATE clinic.hub_ghtk_shipment
         SET tracking_code = $3,
             state = 'confirmed',
             status_code = $4,
             status_text = $5,
             fee_vnd = $6,
             insurance_fee_vnd = $7,
             estimated_pick_at = $8,
             estimated_deliver_at = $9,
             cancellable = $10,
             error = NULL,
             history_json = $11,
             synced_at = now(),
             updated_at = now()
         WHERE clinic_id = $1 AND id = $2
         RETURNING {SHIPMENT_COLUMNS}"
    ))
    .bind(clinic_id)
    .bind(row.id)
    .bind(&params.tracking_code)
    .bind(params.status_code)
    .bind(&status_text)
    .bind(params.fee_vnd)
    .bind(params.insurance_fee_vnd)
    .bind(params.estimated_pick_at)
    .bind(params.estimated_deliver_at)
    .bind(cancellable)
    .bind(Json(&history))
    .fetch_one(pool)
    .await
    .map_err(map_db_err)?;

    Ok(updated)
}

pub async fn mark_shipment_outcome(
    pool: &PgPool,
    clinic_id: Uuid,
    row: &ShipmentRow,
    state: HubGhtkShipmentState,
    source: &str,
    error_message: Option<&str>,
) -> HubResult<ShipmentRow> {
    let status_text = model::shipment_status_text(state, row.status_code);
    let cancellable = model::is_cancellable(state, row.status_code);
    let mut history = row.history();
    model::append_history(
        &mut history,
        HubGhtkShipmentEvent {
            at: Utc::now(),
            source: source.to_string(),
            status_code: row.status_code,
            status_text: status_text.clone(),
            reason: error_message.map(ToOwned::to_owned),
        },
    );

    let updated: ShipmentRow = sqlx::query_as(&format!(
        "UPDATE clinic.hub_ghtk_shipment
         SET state = $3,
             status_text = $4,
             cancellable = $5,
             error = $6,
             history_json = $7,
             updated_at = now()
         WHERE clinic_id = $1 AND id = $2
         RETURNING {SHIPMENT_COLUMNS}"
    ))
    .bind(clinic_id)
    .bind(row.id)
    .bind(state.as_str())
    .bind(&status_text)
    .bind(cancellable)
    .bind(error_message)
    .bind(Json(&history))
    .fetch_one(pool)
    .await
    .map_err(map_db_err)?;

    Ok(updated)
}

/// Remove a newly inserted `sending` row that never reached GHTK so the same `partner_id`
/// remains clean for retry.
pub async fn delete_unsent_shipment(pool: &PgPool, clinic_id: Uuid, id: Uuid) -> HubResult<()> {
    sqlx::query(
        "DELETE FROM clinic.hub_ghtk_shipment
         WHERE clinic_id = $1 AND id = $2 AND state = 'sending' AND tracking_code IS NULL",
    )
    .bind(clinic_id)
    .bind(id)
    .execute(pool)
    .await
    .map_err(map_db_err)?;
    Ok(())
}

pub struct TrackedUpdateParams {
    pub tracking_code: String,
    pub status_code: i32,
    pub fee_vnd: Option<i64>,
    pub insurance_fee_vnd: Option<i64>,
    pub cod_vnd: Option<i64>,
    pub weight_grams: Option<i32>,
    pub estimated_pick_at: Option<DateTime<Utc>>,
    pub estimated_deliver_at: Option<DateTime<Utc>>,
    pub event_at: Option<DateTime<Utc>>,
}

pub async fn apply_tracked_update(
    pool: &PgPool,
    clinic_id: Uuid,
    row: &ShipmentRow,
    params: TrackedUpdateParams,
) -> HubResult<ShipmentRow> {
    let state = HubGhtkShipmentState::Confirmed;
    let status_text = model::status_text(params.status_code);
    let cancellable = model::is_cancellable(state, Some(params.status_code));
    let mut history = row.history();
    let changed = row.status_code != Some(params.status_code)
        || row.state_enum() != HubGhtkShipmentState::Confirmed
        || history.is_empty();
    if changed {
        model::append_history(
            &mut history,
            HubGhtkShipmentEvent {
                at: params.event_at.unwrap_or_else(Utc::now),
                source: "refresh".to_string(),
                status_code: Some(params.status_code),
                status_text: status_text.clone(),
                reason: None,
            },
        );
    }

    let updated: ShipmentRow = sqlx::query_as(&format!(
        "UPDATE clinic.hub_ghtk_shipment
         SET tracking_code = $3,
             state = 'confirmed',
             status_code = $4,
             status_text = $5,
             cancellable = $6,
             fee_vnd = COALESCE($7, fee_vnd),
             insurance_fee_vnd = COALESCE($8, insurance_fee_vnd),
             cod_vnd = COALESCE($9, cod_vnd),
             weight_grams = COALESCE($10, weight_grams),
             estimated_pick_at = COALESCE($11, estimated_pick_at),
             estimated_deliver_at = COALESCE($12, estimated_deliver_at),
             error = NULL,
             history_json = $13,
             synced_at = now(),
             updated_at = now()
         WHERE clinic_id = $1 AND id = $2
         RETURNING {SHIPMENT_COLUMNS}"
    ))
    .bind(clinic_id)
    .bind(row.id)
    .bind(&params.tracking_code)
    .bind(params.status_code)
    .bind(&status_text)
    .bind(cancellable)
    .bind(params.fee_vnd)
    .bind(params.insurance_fee_vnd)
    .bind(params.cod_vnd)
    .bind(params.weight_grams)
    .bind(params.estimated_pick_at)
    .bind(params.estimated_deliver_at)
    .bind(Json(&history))
    .fetch_one(pool)
    .await
    .map_err(map_db_err)?;

    Ok(updated)
}

pub async fn mark_shipment_cancelled(
    pool: &PgPool,
    ctx: &ActionContext,
    row: &ShipmentRow,
    reason: Option<&str>,
) -> HubResult<ShipmentRow> {
    let db = ClinicDb::new(pool.clone(), ctx.clinic_id);
    let mut tx = db.begin().await?;

    let status_text = model::status_text(-1);
    let mut history = row.history();
    model::append_history(
        &mut history,
        HubGhtkShipmentEvent {
            at: Utc::now(),
            source: "cancel".to_string(),
            status_code: Some(-1),
            status_text: status_text.clone(),
            reason: reason.map(ToOwned::to_owned),
        },
    );

    let updated: ShipmentRow = sqlx::query_as(&format!(
        "UPDATE clinic.hub_ghtk_shipment
         SET state = 'confirmed',
             status_code = -1,
             status_text = $3,
             cancellable = false,
             error = NULL,
             history_json = $4,
             synced_at = now(),
             updated_at = now()
         WHERE clinic_id = $1 AND id = $2
         RETURNING {SHIPMENT_COLUMNS}"
    ))
    .bind(ctx.clinic_id)
    .bind(row.id)
    .bind(&status_text)
    .bind(Json(&history))
    .fetch_one(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let mut details = JsonObject::new();
    details.insert("partner_id".to_string(), json!(row.partner_id));
    details.insert("tracking_code".to_string(), json!(row.tracking_code));
    audit::record(
        &mut tx,
        ctx,
        "hub_ghtk.shipment.cancel",
        "hub_ghtk_shipment",
        Some(&row.id.to_string()),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    Ok(updated)
}

pub async fn record_cancel_unknown_outcome(
    pool: &PgPool,
    clinic_id: Uuid,
    row: &ShipmentRow,
    error_message: &str,
) -> HubResult<()> {
    let mut history = row.history();
    model::append_history(
        &mut history,
        HubGhtkShipmentEvent {
            at: Utc::now(),
            source: "cancel".to_string(),
            status_code: row.status_code,
            status_text: "Chưa rõ kết quả hủy vận đơn".to_string(),
            reason: Some(error_message.to_string()),
        },
    );
    sqlx::query(
        "UPDATE clinic.hub_ghtk_shipment
         SET error = $3,
             history_json = $4,
             updated_at = now()
         WHERE clinic_id = $1 AND id = $2",
    )
    .bind(clinic_id)
    .bind(row.id)
    .bind(error_message)
    .bind(Json(&history))
    .execute(pool)
    .await
    .map_err(map_db_err)?;
    Ok(())
}

pub async fn list_webhooks(
    pool: &PgPool,
    clinic_id: Uuid,
    limit: i64,
) -> HubResult<HubList<HubGhtkWebhookEvent>> {
    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM clinic.hub_ghtk_webhook_event WHERE clinic_id = $1",
    )
    .bind(clinic_id)
    .fetch_one(pool)
    .await
    .map_err(map_db_err)?;

    let rows: Vec<WebhookEventRow> = sqlx::query_as(&format!(
        "SELECT {WEBHOOK_COLUMNS}
         FROM clinic.hub_ghtk_webhook_event
         WHERE clinic_id = $1
         ORDER BY received_at DESC, id DESC
         LIMIT $2"
    ))
    .bind(clinic_id)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(map_db_err)?;

    let items = rows.into_iter().map(WebhookEventRow::into_event).collect();
    Ok(HubList { items, total })
}

pub enum WebhookInsert {
    New(Uuid),
    Duplicate { id: Uuid, duplicates: i32 },
}

pub async fn record_webhook_or_duplicate(
    pool: &PgPool,
    clinic_id: Uuid,
    parsed: &ParsedWebhook,
) -> HubResult<WebhookInsert> {
    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO clinic.hub_ghtk_webhook_event (
             clinic_id, dedup_key, event_at, tracking_code, partner_id,
             status_code, status_text, reason_code, reason,
             fee_vnd, cod_vnd, weight_grams, outcome, raw_json
         )
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, 'accepted', $13)
         ON CONFLICT (dedup_key) DO NOTHING
         RETURNING id",
    )
    .bind(clinic_id)
    .bind(&parsed.dedup_key)
    .bind(parsed.event_at)
    .bind(&parsed.tracking_code)
    .bind(&parsed.partner_id)
    .bind(parsed.status_code)
    .bind(&parsed.status_text)
    .bind(&parsed.reason_code)
    .bind(&parsed.reason)
    .bind(parsed.fee_vnd)
    .bind(parsed.cod_vnd)
    .bind(parsed.weight_grams)
    .bind(Json(&parsed.raw_json))
    .fetch_optional(pool)
    .await
    .map_err(map_db_err)?;

    if let Some(id) = inserted {
        return Ok(WebhookInsert::New(id));
    }

    let (id, duplicates): (Uuid, i32) = sqlx::query_as(
        "UPDATE clinic.hub_ghtk_webhook_event
         SET duplicates = duplicates + 1
         WHERE clinic_id = $1 AND dedup_key = $2
         RETURNING id, duplicates",
    )
    .bind(clinic_id)
    .bind(&parsed.dedup_key)
    .fetch_one(pool)
    .await
    .map_err(map_db_err)?;

    Ok(WebhookInsert::Duplicate { id, duplicates })
}

pub async fn update_webhook_outcome(
    pool: &PgPool,
    clinic_id: Uuid,
    event_id: Uuid,
    outcome: HubGhtkWebhookOutcome,
    error: Option<&str>,
) -> HubResult<()> {
    sqlx::query(
        "UPDATE clinic.hub_ghtk_webhook_event
         SET outcome = $3,
             error = $4
         WHERE clinic_id = $1 AND id = $2",
    )
    .bind(clinic_id)
    .bind(event_id)
    .bind(outcome.as_str())
    .bind(error)
    .execute(pool)
    .await
    .map_err(map_db_err)?;
    Ok(())
}

pub struct WebhookShipmentUpdate {
    pub tracking_code: String,
    pub partner_id: Option<String>,
    pub status_code: i32,
    pub reason: Option<String>,
    pub fee_vnd: Option<i64>,
    pub insurance_fee_vnd: Option<i64>,
    pub cod_vnd: Option<i64>,
    pub weight_grams: Option<i32>,
    pub estimated_pick_at: Option<DateTime<Utc>>,
    pub estimated_deliver_at: Option<DateTime<Utc>>,
    pub event_at: Option<DateTime<Utc>>,
    pub verified_from_carrier: bool,
}

pub async fn apply_webhook_to_shipment(
    pool: &PgPool,
    clinic_id: Uuid,
    update: WebhookShipmentUpdate,
) -> HubResult<HubGhtkWebhookOutcome> {
    let db = ClinicDb::new(pool.clone(), clinic_id);
    let mut tx = db.begin().await?;

    let row: Option<ShipmentRow> = sqlx::query_as(&format!(
        "SELECT {SHIPMENT_COLUMNS}
         FROM clinic.hub_ghtk_shipment
         WHERE clinic_id = $1
           AND (tracking_code = $2 OR ($3::text IS NOT NULL AND partner_id = $3))
         ORDER BY CASE WHEN tracking_code = $2 THEN 0 ELSE 1 END, created_at DESC
         LIMIT 1
         FOR UPDATE"
    ))
    .bind(clinic_id)
    .bind(&update.tracking_code)
    .bind(&update.partner_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let Some(row) = row else {
        tx.commit().await.map_err(map_db_err)?;
        return Ok(HubGhtkWebhookOutcome::Unmatched);
    };

    let mut history = row.history();
    if !update.verified_from_carrier {
        if let Some(event_at) = update.event_at {
            let newest = history
                .iter()
                .filter(|e| e.source == "webhook" || e.source == "refresh")
                .map(|e| e.at)
                .max();
            if newest.is_some_and(|latest| event_at < latest) {
                tx.commit().await.map_err(map_db_err)?;
                return Ok(HubGhtkWebhookOutcome::Stale);
            }
        }
    }

    let state = HubGhtkShipmentState::Confirmed;
    let status_text = model::status_text(update.status_code);
    let cancellable = model::is_cancellable(state, Some(update.status_code));
    model::append_history(
        &mut history,
        HubGhtkShipmentEvent {
            at: update.event_at.unwrap_or_else(Utc::now),
            source: "webhook".to_string(),
            status_code: Some(update.status_code),
            status_text: status_text.clone(),
            reason: update.reason,
        },
    );

    sqlx::query(
        "UPDATE clinic.hub_ghtk_shipment
         SET tracking_code = $3,
             state = 'confirmed',
             status_code = $4,
             status_text = $5,
             cancellable = $6,
             fee_vnd = COALESCE($7, fee_vnd),
             insurance_fee_vnd = COALESCE($8, insurance_fee_vnd),
             cod_vnd = COALESCE($9, cod_vnd),
             weight_grams = COALESCE($10, weight_grams),
             estimated_pick_at = COALESCE($11, estimated_pick_at),
             estimated_deliver_at = COALESCE($12, estimated_deliver_at),
             error = NULL,
             history_json = $13,
             synced_at = now(),
             updated_at = now()
         WHERE clinic_id = $1 AND id = $2",
    )
    .bind(clinic_id)
    .bind(row.id)
    .bind(&update.tracking_code)
    .bind(update.status_code)
    .bind(&status_text)
    .bind(cancellable)
    .bind(update.fee_vnd)
    .bind(update.insurance_fee_vnd)
    .bind(update.cod_vnd)
    .bind(update.weight_grams)
    .bind(update.estimated_pick_at)
    .bind(update.estimated_deliver_at)
    .bind(Json(&history))
    .execute(&mut *tx)
    .await
    .map_err(map_db_err)?;

    tx.commit().await.map_err(map_db_err)?;
    Ok(HubGhtkWebhookOutcome::Processed)
}
