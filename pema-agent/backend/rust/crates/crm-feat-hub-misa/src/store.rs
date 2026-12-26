//! PostgreSQL persistence and business logic for MISA AMIS Kế toán.
//!
//! Tables used:
//! - `clinic.hub_misa_config` (`0004_native_hub.sql`)
//! - `clinic.hub_misa_voucher` (`0004_native_hub.sql`)
//! - `clinic."order"`, `clinic.order_item`, `clinic.patient`, `clinic.payment` (`0001_baseline.sql`)
//!
//! All SQL uses runtime `sqlx::query` / `sqlx::query_as` / `sqlx::query_scalar` (never `sqlx::query!`).

use chrono::{DateTime, Days, Duration as ChronoDuration, NaiveDate, Utc};
use crm_auth_http::CrmHttpState;
use crm_contracts::common::{today_vn, JsonObject};
use crm_contracts::errors::DomainError;
use crm_contracts::ActionContext;
use crm_db_core::{audit, map_db_err, ClinicDb};
use crm_hub_types::{
    mask_tail, open_hub_secret, seal_hub_secret, HubList, HubMisaConfig, HubMisaConfigInput,
    HubMisaConnectionStatus, HubMisaMode, HubMisaReconcileReport, HubMisaReconcileRow,
    HubMisaReconcileStatus, HubMisaSyncInput, HubMisaVoucher, HubMisaVoucherLine,
    HubMisaVoucherStatus,
};
use serde_json::json;
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::{FromRow, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::{MisaError, MisaResult};
use crate::misa_api::{self, MisaApiError, MisaCredentials, SaveVoucherRequest};

const LIST_LIMIT: i64 = 200;
const RECONCILE_LIMIT: i64 = 1_000;
const DEFAULT_RECONCILE_DAYS: u64 = 30;
const MAX_RECONCILE_SPAN_DAYS: i64 = 366;
const TOKEN_REFRESH_MARGIN_SECONDS: i64 = 60;

const MAX_ORG_LEN: usize = 120;
const MAX_CLIENT_ID_LEN: usize = 120;
const MAX_ACCESS_CODE_LEN: usize = 2_048;
const MAX_BRANCH_OR_STOCK_LEN: usize = 64;
const MAX_CUSTOMER_CODE_LEN: usize = 120;

const CONFIG_COLUMNS: &str = "clinic_id, mode, client_id_cipher, client_id_masked, \
    access_code_cipher, org_company_code, branch_id, stock_id, status, \
    access_token_cipher, token_expires_at, last_error, updated_at";

const VOUCHER_COLUMNS: &str = "id, clinic_id, ref_no, misa_ref_no, order_id, patient_id, \
    patient_code, patient_name, customer_code, status, total_vnd, received_vnd, \
    lines_json, error, attempts, created_at, synced_at";

#[derive(Debug)]
struct ConfigRow {
    clinic_id: Uuid,
    mode: String,
    client_id_cipher: Option<String>,
    client_id_masked: Option<String>,
    access_code_cipher: Option<String>,
    org_company_code: String,
    branch_id: Option<String>,
    stock_id: Option<String>,
    status: String,
    access_token_cipher: Option<String>,
    token_expires_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
    updated_at: Option<DateTime<Utc>>,
}

impl<'r> FromRow<'r, PgRow> for ConfigRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            clinic_id: row.try_get("clinic_id")?,
            mode: row.try_get("mode")?,
            client_id_cipher: row.try_get("client_id_cipher")?,
            client_id_masked: row.try_get("client_id_masked")?,
            access_code_cipher: row.try_get("access_code_cipher")?,
            org_company_code: row.try_get("org_company_code")?,
            branch_id: row.try_get("branch_id")?,
            stock_id: row.try_get("stock_id")?,
            status: row.try_get("status")?,
            access_token_cipher: row.try_get("access_token_cipher")?,
            token_expires_at: row.try_get("token_expires_at")?,
            last_error: row.try_get("last_error")?,
            updated_at: row.try_get("updated_at")?,
        })
    }
}

impl ConfigRow {
    fn mode_enum(&self) -> HubMisaMode {
        HubMisaMode::parse(&self.mode).unwrap_or(HubMisaMode::Sandbox)
    }

    fn is_configured(&self) -> bool {
        !self.org_company_code.trim().is_empty()
            && self
                .client_id_cipher
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            && self
                .access_code_cipher
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
    }

    fn into_wire(self) -> HubMisaConfig {
        let mode = self.mode_enum();
        let client_id_set = self
            .client_id_cipher
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let access_code_set = self
            .access_code_cipher
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let configured = !self.org_company_code.trim().is_empty()
            && client_id_set
            && access_code_set;

        let mut status = if !configured {
            HubMisaConnectionStatus::NotConfigured
        } else {
            HubMisaConnectionStatus::parse(&self.status)
                .unwrap_or(HubMisaConnectionStatus::Unverified)
        };
        if status == HubMisaConnectionStatus::Connected
            && mode == HubMisaMode::Production
            && self
                .token_expires_at
                .is_some_and(|expires| expires <= Utc::now())
        {
            status = HubMisaConnectionStatus::Expired;
        }

        HubMisaConfig {
            configured,
            mode,
            client_id_set,
            client_id_masked: if client_id_set {
                self.client_id_masked
            } else {
                None
            },
            access_code_set,
            org_company_code: self.org_company_code,
            branch_id: self.branch_id,
            stock_id: self.stock_id,
            status,
            token_expires_at: self.token_expires_at,
            last_error: self.last_error,
            updated_at: self.updated_at,
        }
    }
}

fn default_unconfigured() -> HubMisaConfig {
    HubMisaConfig {
        configured: false,
        mode: HubMisaMode::Sandbox,
        client_id_set: false,
        client_id_masked: None,
        access_code_set: false,
        org_company_code: String::new(),
        branch_id: None,
        stock_id: None,
        status: HubMisaConnectionStatus::NotConfigured,
        token_expires_at: None,
        last_error: None,
        updated_at: None,
    }
}

#[derive(Debug)]
struct VoucherRow {
    id: Uuid,
    #[allow(dead_code)]
    clinic_id: Uuid,
    ref_no: String,
    misa_ref_no: Option<String>,
    order_id: Uuid,
    patient_id: Option<Uuid>,
    patient_code: Option<String>,
    patient_name: Option<String>,
    customer_code: Option<String>,
    status: String,
    total_vnd: i64,
    received_vnd: i64,
    lines_json: Json<Vec<HubMisaVoucherLine>>,
    error: Option<String>,
    attempts: i32,
    created_at: DateTime<Utc>,
    synced_at: Option<DateTime<Utc>>,
}

impl<'r> FromRow<'r, PgRow> for VoucherRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            clinic_id: row.try_get("clinic_id")?,
            ref_no: row.try_get("ref_no")?,
            misa_ref_no: row.try_get("misa_ref_no")?,
            order_id: row.try_get("order_id")?,
            patient_id: row.try_get("patient_id")?,
            patient_code: row.try_get("patient_code")?,
            patient_name: row.try_get("patient_name")?,
            customer_code: row.try_get("customer_code")?,
            status: row.try_get("status")?,
            total_vnd: row.try_get("total_vnd")?,
            received_vnd: row.try_get("received_vnd")?,
            lines_json: row.try_get("lines_json")?,
            error: row.try_get("error")?,
            attempts: row.try_get("attempts")?,
            created_at: row.try_get("created_at")?,
            synced_at: row.try_get("synced_at")?,
        })
    }
}

impl VoucherRow {
    fn into_wire(self) -> MisaResult<HubMisaVoucher> {
        let status = HubMisaVoucherStatus::parse(&self.status).ok_or_else(|| {
            tracing::error!(voucher_id = %self.id, status = %self.status, "invalid MISA voucher status in DB");
            DomainError::internal("Không đọc được trạng thái chứng từ MISA đã lưu.")
        })?;
        Ok(HubMisaVoucher {
            id: self.id,
            ref_no: self.ref_no,
            misa_ref_no: self.misa_ref_no,
            order_id: self.order_id,
            patient_id: self.patient_id,
            patient_code: self.patient_code,
            patient_name: self.patient_name,
            customer_code: self.customer_code,
            status,
            total_vnd: self.total_vnd,
            received_vnd: self.received_vnd,
            lines: self.lines_json.0,
            error: self.error,
            attempts: self.attempts,
            created_at: self.created_at,
            synced_at: self.synced_at,
        })
    }
}

#[derive(Debug)]
struct OrderForSyncRow {
    id: Uuid,
    patient_id: Uuid,
    status: String,
    order_date: NaiveDate,
    total_vnd: i64,
    received_vnd: i64,
    invoice_id: Option<Uuid>,
    patient_code: String,
    patient_name: String,
}

impl<'r> FromRow<'r, PgRow> for OrderForSyncRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            patient_id: row.try_get("patient_id")?,
            status: row.try_get("status")?,
            order_date: row.try_get("order_date")?,
            total_vnd: row.try_get("total_vnd")?,
            received_vnd: row.try_get("received_vnd")?,
            invoice_id: row.try_get("invoice_id")?,
            patient_code: row.try_get("patient_code")?,
            patient_name: row.try_get("patient_name")?,
        })
    }
}

#[derive(Debug)]
struct OrderItemRow {
    product_code: String,
    name: String,
    unit: String,
    quantity: i32,
    unit_price_vnd: i64,
}

impl<'r> FromRow<'r, PgRow> for OrderItemRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            product_code: row.try_get("product_code")?,
            name: row.try_get("name")?,
            unit: row.try_get("unit")?,
            quantity: row.try_get("quantity")?,
            unit_price_vnd: row.try_get("unit_price_vnd")?,
        })
    }
}

#[derive(Debug)]
struct ReconcileSqlRow {
    order_id: Uuid,
    order_date: NaiveDate,
    patient_code: String,
    patient_name: String,
    order_total_vnd: i64,
    paid_vnd: i64,
    voucher_id: Option<Uuid>,
    voucher_ref_no: Option<String>,
    voucher_total_vnd: Option<i64>,
    voucher_status: Option<String>,
}

impl<'r> FromRow<'r, PgRow> for ReconcileSqlRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            order_id: row.try_get("order_id")?,
            order_date: row.try_get("order_date")?,
            patient_code: row.try_get("patient_code")?,
            patient_name: row.try_get("patient_name")?,
            order_total_vnd: row.try_get("order_total_vnd")?,
            paid_vnd: row.try_get("paid_vnd")?,
            voucher_id: row.try_get("voucher_id")?,
            voucher_ref_no: row.try_get("voucher_ref_no")?,
            voucher_total_vnd: row.try_get("voucher_total_vnd")?,
            voucher_status: row.try_get("voucher_status")?,
        })
    }
}

fn clean_required_field(raw: &str, max_len: usize, label: &str) -> MisaResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(MisaError::invalid(format!("Thiếu {label}.")));
    }
    if trimmed.chars().count() > max_len {
        return Err(MisaError::invalid(format!(
            "{label} vượt quá độ dài tối đa {max_len} ký tự."
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(MisaError::invalid(format!(
            "{label} chứa ký tự không hợp lệ."
        )));
    }
    Ok(trimmed.to_string())
}

fn clean_optional_field(
    raw: Option<&str>,
    max_len: usize,
    label: &str,
) -> MisaResult<Option<String>> {
    let Some(value) = raw else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > max_len {
        return Err(MisaError::invalid(format!(
            "{label} vượt quá độ dài tối đa {max_len} ký tự."
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(MisaError::invalid(format!(
            "{label} chứa ký tự không hợp lệ."
        )));
    }
    Ok(Some(trimmed.to_string()))
}

fn generate_ref_no(order_date: NaiveDate, order_id: Uuid) -> String {
    let hex = order_id.simple().to_string();
    let short = &hex[..10].to_ascii_uppercase();
    format!("BH-{}-{short}", order_date.format("%y%m%d"))
}

/// Read the clinic's MISA configuration (never exposes plaintext secrets).
pub async fn get_config(state: &CrmHttpState) -> MisaResult<HubMisaConfig> {
    let row: Option<ConfigRow> = sqlx::query_as(&format!(
        "SELECT {CONFIG_COLUMNS} FROM clinic.hub_misa_config WHERE clinic_id = $1"
    ))
    .bind(state.clinic_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(map_db_err)?;

    Ok(row.map_or_else(default_unconfigured, ConfigRow::into_wire))
}

/// Save MISA configuration. Leaving `client_id` or `access_code` absent or blank keeps the
/// previously stored encrypted secret.
pub async fn save_config(
    state: &CrmHttpState,
    ctx: &ActionContext,
    input: HubMisaConfigInput,
) -> MisaResult<HubMisaConfig> {
    let org_company_code =
        clean_required_field(&input.org_company_code, MAX_ORG_LEN, "mã công ty MISA")?;
    let branch_id =
        clean_optional_field(input.branch_id.as_deref(), MAX_BRANCH_OR_STOCK_LEN, "ID chi nhánh")?;
    let stock_id =
        clean_optional_field(input.stock_id.as_deref(), MAX_BRANCH_OR_STOCK_LEN, "ID kho")?;
    let new_client_id =
        clean_optional_field(input.client_id.as_deref(), MAX_CLIENT_ID_LEN, "ClientID")?;
    let new_access_code = clean_optional_field(
        input.access_code.as_deref(),
        MAX_ACCESS_CODE_LEN,
        "mã kết nối (access_code)",
    )?;

    let jwt_secret = state.jwt_secret()?;
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut tx = db.begin().await?;

    let existing: Option<ConfigRow> = sqlx::query_as(&format!(
        "SELECT {CONFIG_COLUMNS} FROM clinic.hub_misa_config WHERE clinic_id = $1 FOR UPDATE"
    ))
    .bind(state.clinic_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let (client_id_cipher, client_id_masked) = match new_client_id.as_deref() {
        Some(plain) => (
            Some(seal_hub_secret(jwt_secret, plain)?),
            Some(mask_tail(plain)),
        ),
        None => match existing.as_ref() {
            Some(old) => (old.client_id_cipher.clone(), old.client_id_masked.clone()),
            None => (None, None),
        },
    };

    let access_code_cipher = match new_access_code.as_deref() {
        Some(plain) => Some(seal_hub_secret(jwt_secret, plain)?),
        None => existing
            .as_ref()
            .and_then(|old| old.access_code_cipher.clone()),
    };

    if client_id_cipher
        .as_deref()
        .is_none_or(|s| s.trim().is_empty())
    {
        return Err(MisaError::invalid("Thiếu ClientID MISA."));
    }
    if access_code_cipher
        .as_deref()
        .is_none_or(|s| s.trim().is_empty())
    {
        return Err(MisaError::invalid("Thiếu mã kết nối (access_code) MISA."));
    }

    let creds_changed = match existing.as_ref() {
        None => true,
        Some(old) => {
            old.mode != input.mode.as_str()
                || old.org_company_code != org_company_code
                || old.branch_id != branch_id
                || new_client_id.is_some()
                || new_access_code.is_some()
        }
    };

    let (status, access_token_cipher, token_expires_at, last_error) = if creds_changed {
        let initial_status = match input.mode {
            HubMisaMode::Sandbox => HubMisaConnectionStatus::Connected.as_str().to_string(),
            HubMisaMode::Production => HubMisaConnectionStatus::Unverified.as_str().to_string(),
        };
        (initial_status, None, None, None)
    } else if let Some(old) = existing.as_ref() {
        (
            old.status.clone(),
            old.access_token_cipher.clone(),
            old.token_expires_at,
            old.last_error.clone(),
        )
    } else {
        (
            HubMisaConnectionStatus::Unverified.as_str().to_string(),
            None,
            None,
            None,
        )
    };

    let saved: ConfigRow = sqlx::query_as(&format!(
        "INSERT INTO clinic.hub_misa_config (
             clinic_id, mode, client_id_cipher, client_id_masked, access_code_cipher,
             org_company_code, branch_id, stock_id, status,
             access_token_cipher, token_expires_at, last_error, updated_at
         )
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, now())
         ON CONFLICT (clinic_id) DO UPDATE SET
             mode = EXCLUDED.mode,
             client_id_cipher = EXCLUDED.client_id_cipher,
             client_id_masked = EXCLUDED.client_id_masked,
             access_code_cipher = EXCLUDED.access_code_cipher,
             org_company_code = EXCLUDED.org_company_code,
             branch_id = EXCLUDED.branch_id,
             stock_id = EXCLUDED.stock_id,
             status = EXCLUDED.status,
             access_token_cipher = EXCLUDED.access_token_cipher,
             token_expires_at = EXCLUDED.token_expires_at,
             last_error = EXCLUDED.last_error,
             updated_at = now()
         RETURNING {CONFIG_COLUMNS}"
    ))
    .bind(state.clinic_id)
    .bind(input.mode.as_str())
    .bind(&client_id_cipher)
    .bind(&client_id_masked)
    .bind(&access_code_cipher)
    .bind(&org_company_code)
    .bind(&branch_id)
    .bind(&stock_id)
    .bind(&status)
    .bind(&access_token_cipher)
    .bind(token_expires_at)
    .bind(&last_error)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let mut details = JsonObject::new();
    details.insert("mode".to_string(), json!(input.mode.as_str()));
    details.insert("org_company_code".to_string(), json!(org_company_code));
    details.insert(
        "client_id_updated".to_string(),
        json!(new_client_id.is_some()),
    );
    details.insert(
        "access_code_updated".to_string(),
        json!(new_access_code.is_some()),
    );
    details.insert("has_branch_id".to_string(), json!(branch_id.is_some()));
    details.insert("has_stock_id".to_string(), json!(stock_id.is_some()));
    audit::record(
        &mut tx,
        ctx,
        "hub_misa.config.update",
        "hub_misa_config",
        Some(&saved.clinic_id.to_string()),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    Ok(saved.into_wire())
}

/// List the newest MISA vouchers for the clinic, with total row count.
pub async fn list_vouchers(state: &CrmHttpState) -> MisaResult<HubList<HubMisaVoucher>> {
    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM clinic.hub_misa_voucher WHERE clinic_id = $1",
    )
    .bind(state.clinic_id)
    .fetch_one(&state.pool)
    .await
    .map_err(map_db_err)?;

    let rows: Vec<VoucherRow> = sqlx::query_as(&format!(
        "SELECT {VOUCHER_COLUMNS}
         FROM clinic.hub_misa_voucher
         WHERE clinic_id = $1
         ORDER BY created_at DESC, id DESC
         LIMIT $2"
    ))
    .bind(state.clinic_id)
    .bind(LIST_LIMIT)
    .fetch_all(&state.pool)
    .await
    .map_err(map_db_err)?;

    let items = rows
        .into_iter()
        .map(VoucherRow::into_wire)
        .collect::<MisaResult<Vec<_>>>()?;
    Ok(HubList { items, total })
}

/// Sync one approved CRM order to MISA as a single sales voucher.
///
/// Guarantees:
/// - At most one voucher per `order_id` (`UNIQUE (order_id)` + row lock).
/// - If an existing voucher is `synced`, `pending`, or `unknown_outcome`, returns it untouched
///   without calling MISA again.
/// - Only a `failed` voucher may be retried.
/// - Executed in a detached Tokio task so a client disconnect mid-flight cannot leave the voucher
///   stuck in `pending`.
pub async fn sync_voucher(
    state: CrmHttpState,
    ctx: ActionContext,
    input: HubMisaSyncInput,
) -> MisaResult<HubMisaVoucher> {
    let customer_override = clean_optional_field(
        input.customer_code.as_deref(),
        MAX_CUSTOMER_CODE_LEN,
        "mã khách hàng MISA",
    )?;
    let order_id = input.order_id;

    tokio::spawn(async move { sync_voucher_once(&state, &ctx, order_id, customer_override).await })
        .await
        .map_err(|err| {
            tracing::error!(error = %err, "MISA voucher sync task stopped unexpectedly");
            MisaError::bad_gateway(
                "Chưa rõ kết quả gửi chứng từ sang MISA. Xem lại đối soát trước khi thử lại.",
            )
        })?
}

struct ClaimedVoucher {
    voucher: VoucherRow,
    order_date: NaiveDate,
    customer_code: String,
    customer_name: String,
}

enum ClaimOutcome {
    /// This request owns the `pending` transition and must dispatch to MISA or sandbox.
    Mine(ClaimedVoucher),
    /// Existing voucher (`synced`, `pending`, or `unknown_outcome`): return as-is without sending.
    Existing(VoucherRow),
}

async fn claim_voucher_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    order: &OrderForSyncRow,
    lines: &[HubMisaVoucherLine],
    received_vnd: i64,
    customer_code: &str,
    mode: HubMisaMode,
) -> MisaResult<ClaimOutcome> {
    let ref_no = generate_ref_no(order.order_date, order.id);

    let inserted: Option<VoucherRow> = sqlx::query_as(&format!(
        "INSERT INTO clinic.hub_misa_voucher (
             clinic_id, ref_no, order_id, patient_id, patient_code, patient_name,
             customer_code, status, total_vnd, received_vnd, lines_json, attempts
         )
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'pending', $8, $9, $10, 1)
         ON CONFLICT (order_id) DO NOTHING
         RETURNING {VOUCHER_COLUMNS}"
    ))
    .bind(ctx.clinic_id)
    .bind(&ref_no)
    .bind(order.id)
    .bind(order.patient_id)
    .bind(&order.patient_code)
    .bind(&order.patient_name)
    .bind(customer_code)
    .bind(order.total_vnd)
    .bind(received_vnd)
    .bind(Json(lines))
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    if let Some(row) = inserted {
        let mut details = JsonObject::new();
        details.insert("order_id".to_string(), json!(order.id));
        details.insert("ref_no".to_string(), json!(row.ref_no));
        details.insert("mode".to_string(), json!(mode.as_str()));
        details.insert("attempt".to_string(), json!(row.attempts));
        audit::record(
            tx,
            ctx,
            "hub_misa.voucher.sync",
            "hub_misa_voucher",
            Some(&row.id.to_string()),
            Some(details),
        )
        .await?;

        return Ok(ClaimOutcome::Mine(ClaimedVoucher {
            voucher: row,
            order_date: order.order_date,
            customer_code: customer_code.to_string(),
            customer_name: order.patient_name.clone(),
        }));
    }

    let existing: VoucherRow = sqlx::query_as(&format!(
        "SELECT {VOUCHER_COLUMNS}
         FROM clinic.hub_misa_voucher
         WHERE clinic_id = $1 AND order_id = $2
         FOR UPDATE"
    ))
    .bind(ctx.clinic_id)
    .bind(order.id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?
    .ok_or_else(|| DomainError::invalid_state("Đơn hàng này đã có chứng từ MISA."))?;

    let status = HubMisaVoucherStatus::parse(&existing.status);
    // Keep synced, pending, and especially unknown_outcome untouched: never resend blindly.
    if status != Some(HubMisaVoucherStatus::Failed) {
        return Ok(ClaimOutcome::Existing(existing));
    }

    let retried: VoucherRow = sqlx::query_as(&format!(
        "UPDATE clinic.hub_misa_voucher
         SET status = 'pending',
             patient_id = $3,
             patient_code = $4,
             patient_name = $5,
             customer_code = $6,
             total_vnd = $7,
             received_vnd = $8,
             lines_json = $9,
             error = NULL,
             attempts = attempts + 1
         WHERE clinic_id = $1 AND id = $2
         RETURNING {VOUCHER_COLUMNS}"
    ))
    .bind(ctx.clinic_id)
    .bind(existing.id)
    .bind(order.patient_id)
    .bind(&order.patient_code)
    .bind(&order.patient_name)
    .bind(customer_code)
    .bind(order.total_vnd)
    .bind(received_vnd)
    .bind(Json(lines))
    .fetch_one(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let mut details = JsonObject::new();
    details.insert("order_id".to_string(), json!(order.id));
    details.insert("ref_no".to_string(), json!(retried.ref_no));
    details.insert("mode".to_string(), json!(mode.as_str()));
    details.insert("attempt".to_string(), json!(retried.attempts));
    audit::record(
        tx,
        ctx,
        "hub_misa.voucher.retry",
        "hub_misa_voucher",
        Some(&retried.id.to_string()),
        Some(details),
    )
    .await?;

    Ok(ClaimOutcome::Mine(ClaimedVoucher {
        voucher: retried,
        order_date: order.order_date,
        customer_code: customer_code.to_string(),
        customer_name: order.patient_name.clone(),
    }))
}

async fn sync_voucher_once(
    state: &CrmHttpState,
    ctx: &ActionContext,
    order_id: Uuid,
    customer_override: Option<String>,
) -> MisaResult<HubMisaVoucher> {
    let config_row: ConfigRow = sqlx::query_as(&format!(
        "SELECT {CONFIG_COLUMNS} FROM clinic.hub_misa_config WHERE clinic_id = $1"
    ))
    .bind(state.clinic_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(map_db_err)?
    .ok_or_else(|| {
        MisaError::invalid("Chưa cấu hình kết nối MISA. Hãy lưu cấu hình trước khi đồng bộ.")
    })?;

    if !config_row.is_configured() {
        return Err(MisaError::invalid(
            "Chưa đủ thông tin cấu hình MISA (mã công ty, ClientID, mã kết nối).",
        ));
    }

    let mode = config_row.mode_enum();
    let jwt_secret = state.jwt_secret()?;

    let creds = if mode == HubMisaMode::Production {
        let client_id = open_hub_secret(
            jwt_secret,
            config_row.client_id_cipher.as_deref().unwrap_or(""),
        )?;
        let access_code = open_hub_secret(
            jwt_secret,
            config_row.access_code_cipher.as_deref().unwrap_or(""),
        )?;
        Some(MisaCredentials {
            client_id,
            access_code,
            org_company_code: config_row.org_company_code.clone(),
            branch_id: config_row.branch_id.clone(),
            stock_id: config_row.stock_id.clone(),
        })
    } else {
        None
    };

    let cached_token = if mode == HubMisaMode::Production {
        match (
            config_row.access_token_cipher.as_deref(),
            config_row.token_expires_at,
        ) {
            (Some(cipher), Some(expires_at))
                if expires_at > Utc::now() + ChronoDuration::seconds(TOKEN_REFRESH_MARGIN_SECONDS) =>
            {
                open_hub_secret(jwt_secret, cipher).ok()
            }
            _ => None,
        }
    } else {
        None
    };

    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut tx = db.begin().await?;

    let order: OrderForSyncRow = sqlx::query_as(
        r#"
        SELECT
            o.id,
            o.patient_id,
            o.status,
            o.order_date,
            o.total_vnd,
            o.received_vnd,
            o.invoice_id,
            p.code AS patient_code,
            p.full_name AS patient_name
        FROM clinic."order" o
        JOIN clinic.patient p
          ON p.clinic_id = o.clinic_id AND p.id = o.patient_id
        WHERE o.clinic_id = $1 AND o.id = $2
        "#,
    )
    .bind(state.clinic_id)
    .bind(order_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?
    .ok_or_else(|| DomainError::not_found("Không tìm thấy đơn hàng."))?;

    if order.status != "approved" {
        return Err(MisaError::conflict(
            "Chỉ đồng bộ được đơn hàng đã duyệt sang MISA.",
        ));
    }

    let item_rows: Vec<OrderItemRow> = sqlx::query_as(
        "SELECT product_code, name, unit, quantity, unit_price_vnd
         FROM clinic.order_item
         WHERE clinic_id = $1 AND order_id = $2
         ORDER BY line_no ASC",
    )
    .bind(state.clinic_id)
    .bind(order.id)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    if item_rows.is_empty() {
        return Err(MisaError::invalid(
            "Đơn hàng chưa có dòng sản phẩm nào để lập chứng từ MISA.",
        ));
    }

    let mut lines: Vec<HubMisaVoucherLine> = item_rows
        .into_iter()
        .map(|item| {
            let amount_vnd = i64::from(item.quantity).saturating_mul(item.unit_price_vnd);
            HubMisaVoucherLine {
                product_code: item.product_code,
                name: item.name,
                unit: item.unit,
                inventory_item_id: None,
                quantity: f64::from(item.quantity),
                unit_price_vnd: item.unit_price_vnd,
                amount_vnd,
            }
        })
        .collect();

    let payment_sum: i64 = if let Some(invoice_id) = order.invoice_id {
        sqlx::query_scalar(
            "SELECT COALESCE(SUM(amount_vnd), 0)::bigint
             FROM clinic.payment
             WHERE clinic_id = $1 AND invoice_id = $2",
        )
        .bind(state.clinic_id)
        .bind(invoice_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_db_err)?
    } else {
        0
    };
    let received_vnd = payment_sum.max(order.received_vnd);
    let effective_customer_code = customer_override.unwrap_or_else(|| order.patient_code.clone());

    let claimed = match claim_voucher_tx(
        &mut tx,
        ctx,
        &order,
        &lines,
        received_vnd,
        &effective_customer_code,
        mode,
    )
    .await?
    {
        ClaimOutcome::Mine(claimed) => claimed,
        ClaimOutcome::Existing(existing) => {
            tx.commit().await.map_err(map_db_err)?;
            return existing.into_wire();
        }
    };

    // Commit `pending` state before performing any external network call.
    tx.commit().await.map_err(map_db_err)?;

    if mode == HubMisaMode::Sandbox {
        let sandbox_ref = format!("MISA-SB-{}", claimed.voucher.ref_no);
        update_config_status(
            state,
            HubMisaConnectionStatus::Connected,
            None,
            None,
            None,
            false,
        )
        .await;
        return finish_voucher(
            state,
            claimed.voucher.id,
            HubMisaVoucherStatus::Synced,
            Some(sandbox_ref),
            &lines,
            None,
        )
        .await;
    }

    // Production mode: call official MISA AMIS v1 endpoints.
    let creds = creds.ok_or_else(|| DomainError::internal("Thiếu thông tin xác thực MISA."))?;
    let mut token = match cached_token {
        Some(existing) => existing,
        None => match authenticate_and_store(state, jwt_secret, &creds).await {
            Ok(tok) => tok,
            Err(err) => {
                return finish_voucher(
                    state,
                    claimed.voucher.id,
                    HubMisaVoucherStatus::Failed,
                    None,
                    &lines,
                    Some(err.user_message().to_string()),
                )
                .await;
            }
        },
    };

    // Best-effort lookup of MISA `inventory_item_id` by product_code.
    match misa_api::fetch_inventory_item_map(&creds, &token).await {
        Ok(item_map) => apply_inventory_item_map(&mut lines, &item_map),
        Err(MisaApiError::Expired(_)) => {
            if let Ok(fresh) = authenticate_and_store(state, jwt_secret, &creds).await {
                token = fresh;
                if let Ok(item_map) = misa_api::fetch_inventory_item_map(&creds, &token).await {
                    apply_inventory_item_map(&mut lines, &item_map);
                }
            }
        }
        Err(err) => {
            tracing::warn!(error = %err, "MISA inventory dictionary lookup skipped");
        }
    }

    let order_date_str = claimed.order_date.format("%Y-%m-%d").to_string();
    let save_req = SaveVoucherRequest {
        voucher_id: claimed.voucher.id,
        ref_no: &claimed.voucher.ref_no,
        order_date: &order_date_str,
        customer_code: &claimed.customer_code,
        customer_name: &claimed.customer_name,
        total_vnd: claimed.voucher.total_vnd,
        lines: &lines,
    };

    let first_attempt = misa_api::save_voucher(&creds, &token, &save_req).await;
    let final_attempt = match first_attempt {
        // Explicit token expiry from MISA auth layer means the voucher was rejected before posting:
        // refresh token once and try once more with the exact same org_refid/org_refno.
        Err(MisaApiError::Expired(_)) => {
            match authenticate_and_store(state, jwt_secret, &creds).await {
                Ok(fresh_token) => misa_api::save_voucher(&creds, &fresh_token, &save_req).await,
                Err(auth_err) => Err(auth_err),
            }
        }
        other => other,
    };

    match final_attempt {
        Ok(misa_ref_no) => {
            update_config_status(
                state,
                HubMisaConnectionStatus::Connected,
                None,
                None,
                None,
                false,
            )
            .await;
            finish_voucher(
                state,
                claimed.voucher.id,
                HubMisaVoucherStatus::Synced,
                Some(misa_ref_no),
                &lines,
                None,
            )
            .await
        }
        Err(MisaApiError::AuthRefused(msg)) | Err(MisaApiError::Expired(msg)) => {
            update_config_status(
                state,
                HubMisaConnectionStatus::Expired,
                None,
                None,
                Some(&msg),
                true,
            )
            .await;
            finish_voucher(
                state,
                claimed.voucher.id,
                HubMisaVoucherStatus::Failed,
                None,
                &lines,
                Some(msg),
            )
            .await
        }
        Err(MisaApiError::Refused(msg)) => {
            update_config_last_error(state, Some(&msg)).await;
            finish_voucher(
                state,
                claimed.voucher.id,
                HubMisaVoucherStatus::Failed,
                None,
                &lines,
                Some(msg),
            )
            .await
        }
        Err(MisaApiError::UnknownOutcome(msg))
        | Err(MisaApiError::Unavailable(msg))
        | Err(MisaApiError::Contract(msg)) => {
            update_config_status(
                state,
                HubMisaConnectionStatus::Error,
                None,
                None,
                Some(&msg),
                false,
            )
            .await;
            finish_voucher(
                state,
                claimed.voucher.id,
                HubMisaVoucherStatus::UnknownOutcome,
                None,
                &lines,
                Some(msg),
            )
            .await
        }
    }
}

fn apply_inventory_item_map(
    lines: &mut [HubMisaVoucherLine],
    item_map: &std::collections::HashMap<String, String>,
) {
    for line in lines {
        if let Some(item_id) = item_map.get(&line.product_code.to_ascii_uppercase()) {
            line.inventory_item_id = Some(item_id.clone());
        }
    }
}

async fn authenticate_and_store(
    state: &CrmHttpState,
    jwt_secret: &str,
    creds: &MisaCredentials,
) -> Result<String, MisaApiError> {
    match misa_api::authenticate(creds).await {
        Ok(tok) => {
            let sealed = seal_hub_secret(jwt_secret, &tok.value).map_err(|_| {
                MisaApiError::Contract("Không mã hóa được phiên MISA để lưu trữ.".to_string())
            })?;
            update_config_status(
                state,
                HubMisaConnectionStatus::Connected,
                Some(&sealed),
                Some(tok.expires_at),
                None,
                false,
            )
            .await;
            Ok(tok.value)
        }
        Err(err) => {
            let next_status = match err {
                MisaApiError::AuthRefused(_) | MisaApiError::Expired(_) => {
                    HubMisaConnectionStatus::Expired
                }
                _ => HubMisaConnectionStatus::Error,
            };
            update_config_status(
                state,
                next_status,
                None,
                None,
                Some(err.user_message()),
                true,
            )
            .await;
            Err(err)
        }
    }
}

async fn update_config_status(
    state: &CrmHttpState,
    status: HubMisaConnectionStatus,
    token_cipher: Option<&str>,
    token_expires_at: Option<DateTime<Utc>>,
    last_error: Option<&str>,
    clear_token: bool,
) {
    let result = if let Some(cipher) = token_cipher {
        sqlx::query(
            "UPDATE clinic.hub_misa_config
             SET status = $2,
                 access_token_cipher = $3,
                 token_expires_at = $4,
                 last_error = $5,
                 updated_at = now()
             WHERE clinic_id = $1",
        )
        .bind(state.clinic_id)
        .bind(status.as_str())
        .bind(cipher)
        .bind(token_expires_at)
        .bind(last_error)
        .execute(&state.pool)
        .await
    } else if clear_token {
        sqlx::query(
            "UPDATE clinic.hub_misa_config
             SET status = $2,
                 access_token_cipher = NULL,
                 token_expires_at = NULL,
                 last_error = $3,
                 updated_at = now()
             WHERE clinic_id = $1",
        )
        .bind(state.clinic_id)
        .bind(status.as_str())
        .bind(last_error)
        .execute(&state.pool)
        .await
    } else {
        sqlx::query(
            "UPDATE clinic.hub_misa_config
             SET status = $2,
                 last_error = $3,
                 updated_at = now()
             WHERE clinic_id = $1",
        )
        .bind(state.clinic_id)
        .bind(status.as_str())
        .bind(last_error)
        .execute(&state.pool)
        .await
    };

    if let Err(err) = result {
        tracing::error!(error = %err, "failed to update clinic.hub_misa_config status");
    }
}

async fn update_config_last_error(state: &CrmHttpState, last_error: Option<&str>) {
    if let Err(err) = sqlx::query(
        "UPDATE clinic.hub_misa_config
         SET last_error = $2,
             updated_at = now()
         WHERE clinic_id = $1",
    )
    .bind(state.clinic_id)
    .bind(last_error)
    .execute(&state.pool)
    .await
    {
        tracing::error!(error = %err, "failed to update clinic.hub_misa_config last_error");
    }
}

async fn finish_voucher(
    state: &CrmHttpState,
    voucher_id: Uuid,
    status: HubMisaVoucherStatus,
    misa_ref_no: Option<String>,
    lines: &[HubMisaVoucherLine],
    error: Option<String>,
) -> MisaResult<HubMisaVoucher> {
    let row: VoucherRow = sqlx::query_as(&format!(
        "UPDATE clinic.hub_misa_voucher
         SET status = $3,
             misa_ref_no = COALESCE($4, misa_ref_no),
             lines_json = $5,
             error = $6,
             synced_at = CASE WHEN $7 THEN now() ELSE synced_at END
         WHERE clinic_id = $1 AND id = $2
         RETURNING {VOUCHER_COLUMNS}"
    ))
    .bind(state.clinic_id)
    .bind(voucher_id)
    .bind(status.as_str())
    .bind(misa_ref_no)
    .bind(Json(lines))
    .bind(error)
    .bind(status == HubMisaVoucherStatus::Synced)
    .fetch_one(&state.pool)
    .await
    .map_err(|err| {
        tracing::error!(voucher_id = %voucher_id, status = status.as_str(), "MISA voucher outcome not saved");
        map_db_err(err)
    })?;

    row.into_wire()
}

/// Reconcile approved CRM orders (`clinic."order"`, `clinic.payment`) against `clinic.hub_misa_voucher`.
/// Read-only: never mutates rows or sends vouchers.
pub async fn reconcile(
    state: &CrmHttpState,
    from_date: Option<&str>,
    to_date: Option<&str>,
) -> MisaResult<HubMisaReconcileReport> {
    let default_to = today_vn();
    let to = match to_date.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_err(|_| {
            MisaError::invalid("to_date phải đúng định dạng YYYY-MM-DD.")
        })?,
        None => default_to,
    };
    let from = match from_date.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_err(|_| {
            MisaError::invalid("from_date phải đúng định dạng YYYY-MM-DD.")
        })?,
        None => to
            .checked_sub_days(Days::new(DEFAULT_RECONCILE_DAYS - 1))
            .unwrap_or(to),
    };

    if from > to {
        return Err(MisaError::invalid("from_date không được lớn hơn to_date."));
    }
    if (to - from).num_days() > MAX_RECONCILE_SPAN_DAYS {
        return Err(MisaError::invalid(format!(
            "Khoảng thời gian đối soát tối đa {MAX_RECONCILE_SPAN_DAYS} ngày."
        )));
    }

    let sql_rows: Vec<ReconcileSqlRow> = sqlx::query_as(
        r#"
        SELECT
            o.id AS order_id,
            o.order_date,
            p.code AS patient_code,
            p.full_name AS patient_name,
            o.total_vnd AS order_total_vnd,
            GREATEST(o.received_vnd, COALESCE(pay.paid_vnd, 0))::bigint AS paid_vnd,
            v.id AS voucher_id,
            v.ref_no AS voucher_ref_no,
            v.total_vnd AS voucher_total_vnd,
            v.status AS voucher_status
        FROM clinic."order" o
        JOIN clinic.patient p
          ON p.clinic_id = o.clinic_id AND p.id = o.patient_id
        LEFT JOIN clinic.hub_misa_voucher v
          ON v.clinic_id = o.clinic_id AND v.order_id = o.id
        LEFT JOIN (
            SELECT invoice_id, SUM(amount_vnd)::bigint AS paid_vnd
            FROM clinic.payment
            WHERE clinic_id = $1
            GROUP BY invoice_id
        ) pay
          ON o.invoice_id IS NOT NULL AND pay.invoice_id = o.invoice_id
        WHERE o.clinic_id = $1
          AND o.status = 'approved'
          AND o.order_date >= $2
          AND o.order_date <= $3
        ORDER BY o.order_date DESC, o.created_at DESC, o.id DESC
        LIMIT $4
        "#,
    )
    .bind(state.clinic_id)
    .bind(from)
    .bind(to)
    .bind(RECONCILE_LIMIT)
    .fetch_all(&state.pool)
    .await
    .map_err(map_db_err)?;

    let mut order_total_vnd: i64 = 0;
    let mut voucher_count: i32 = 0;
    let mut voucher_total_vnd: i64 = 0;
    let mut matched_count: i32 = 0;
    let mut issue_count: i32 = 0;
    let mut rows = Vec::with_capacity(sql_rows.len());

    for r in sql_rows {
        order_total_vnd = order_total_vnd.saturating_add(r.order_total_vnd);

        let (status, difference_vnd) = match (r.voucher_id, r.voucher_status.as_deref()) {
            (None, _) => (HubMisaReconcileStatus::Missing, 0_i64),
            (Some(_), Some(raw_status)) => {
                let v_total = r.voucher_total_vnd.unwrap_or(0);
                let diff = r.order_total_vnd.saturating_sub(v_total);
                match HubMisaVoucherStatus::parse(raw_status) {
                    Some(HubMisaVoucherStatus::Synced) => {
                        voucher_count = voucher_count.saturating_add(1);
                        voucher_total_vnd = voucher_total_vnd.saturating_add(v_total);
                        if diff != 0 {
                            (HubMisaReconcileStatus::Mismatch, diff)
                        } else if r.paid_vnd > r.order_total_vnd {
                            (
                                HubMisaReconcileStatus::Mismatch,
                                r.order_total_vnd.saturating_sub(r.paid_vnd),
                            )
                        } else {
                            (HubMisaReconcileStatus::Matched, 0)
                        }
                    }
                    Some(HubMisaVoucherStatus::Failed) => (HubMisaReconcileStatus::Failed, diff),
                    Some(HubMisaVoucherStatus::UnknownOutcome)
                    | Some(HubMisaVoucherStatus::Pending)
                    | None => (HubMisaReconcileStatus::UnknownOutcome, diff),
                }
            }
            (Some(_), None) => (HubMisaReconcileStatus::UnknownOutcome, 0),
        };

        if status == HubMisaReconcileStatus::Matched {
            matched_count = matched_count.saturating_add(1);
        } else {
            issue_count = issue_count.saturating_add(1);
        }

        rows.push(HubMisaReconcileRow {
            order_id: r.order_id,
            order_date: r.order_date.format("%Y-%m-%d").to_string(),
            patient_code: r.patient_code,
            patient_name: r.patient_name,
            order_total_vnd: r.order_total_vnd,
            voucher_id: r.voucher_id,
            voucher_ref_no: r.voucher_ref_no,
            voucher_total_vnd: r.voucher_total_vnd,
            difference_vnd,
            status,
        });
    }

    let order_count = i32::try_from(rows.len()).unwrap_or(i32::MAX);

    Ok(HubMisaReconcileReport {
        generated_at: Utc::now(),
        from_date: from.format("%Y-%m-%d").to_string(),
        to_date: to.format("%Y-%m-%d").to_string(),
        order_count,
        order_total_vnd,
        voucher_count,
        voucher_total_vnd,
        difference_vnd: order_total_vnd.saturating_sub(voucher_total_vnd),
        matched_count,
        issue_count,
        rows,
    })
}
