//! PB02 finance, the cash side: invoices for quick orders, idempotent receipts, and owner
//! payment notifications.
//!
//! 1:1 Rust port of `pema/clinic/actions/finance_cash.py`.

use std::str::FromStr;

use chrono::{DateTime, NaiveDate, Utc};
use crm_contracts::common::{to_vn, JsonObject, Page};
use crm_contracts::errors::{DomainError, DomainResult, ErrorCode};
use crm_contracts::finance::{
    BillableOrderOut, InvoiceFromOrder, InvoiceOut, InvoiceSource, NotificationOut, PaymentCreate,
    PaymentMethod, PaymentOut,
};
use crm_contracts::{require, require_any, ActionContext, Permission};
use crm_db_core::invoices::invoice_number;
use crm_db_core::{
    audit, is_unique_violation, load_patient_tx, map_db_err, map_pure_domain_err, not_found,
    now_utc, set_order_payment_state_tx, today_vn, version_conflict, ClinicDb,
};
use crm_domain::finance as domain;
use serde_json::json;
use sqlx::postgres::PgRow;
use sqlx::{Connection, FromRow, Postgres, Row, Transaction};
use uuid::Uuid;

pub const INVOICE_PERMISSIONS: &[Permission] =
    &[Permission::FinanceRead, Permission::FinanceCollect];
pub const NOTIFICATION_TITLE: &str = "Đã nhận thanh toán";
pub const ORDER_WITHOUT_VALUE_MESSAGE: &str = "Đơn có giá trị 0 ₫, không cần hóa đơn.";

const MAX_VND: i64 = 1_000_000_000_000;
const MIN_LIMIT: i64 = 1;
const MAX_LIMIT: i64 = 200;
const MIN_KEY_CHARS: usize = 3;
const MAX_KEY_CHARS: usize = 160;
const VALIDATION_FAILED_MESSAGE: &str = "Dữ liệu gửi lên không hợp lệ.";

fn method_label(method: PaymentMethod) -> &'static str {
    match method {
        PaymentMethod::Cash => "Tiền mặt",
        PaymentMethod::Transfer => "Chuyển khoản",
    }
}

fn validate_pagination(limit: i64, offset: i64) -> DomainResult<()> {
    if !(MIN_LIMIT..=MAX_LIMIT).contains(&limit) || offset < 0 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    Ok(())
}

// --------------------------------------------------------------------------------------- DB rows

struct InvoiceWithPatientRow {
    id: Uuid,
    number: String,
    patient_id: Uuid,
    patient_code: String,
    patient_name: String,
    source: String,
    order_id: Option<Uuid>,
    invoice_date: NaiveDate,
    amount_vnd: i64,
    received_vnd: i64,
}

impl<'r> FromRow<'r, PgRow> for InvoiceWithPatientRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            number: row.try_get("number")?,
            patient_id: row.try_get("patient_id")?,
            patient_code: row.try_get("patient_code")?,
            patient_name: row.try_get("patient_name")?,
            source: row.try_get("source")?,
            order_id: row.try_get("order_id")?,
            invoice_date: row.try_get("invoice_date")?,
            amount_vnd: row.try_get("amount_vnd")?,
            received_vnd: row.try_get("received_vnd")?,
        })
    }
}

struct InvoiceRow {
    id: Uuid,
    number: String,
    patient_id: Uuid,
    source: String,
    order_id: Option<Uuid>,
    invoice_date: NaiveDate,
    amount_vnd: i64,
    received_vnd: i64,
    version: i32,
}

impl<'r> FromRow<'r, PgRow> for InvoiceRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            number: row.try_get("number")?,
            patient_id: row.try_get("patient_id")?,
            source: row.try_get("source")?,
            order_id: row.try_get("order_id")?,
            invoice_date: row.try_get("invoice_date")?,
            amount_vnd: row.try_get("amount_vnd")?,
            received_vnd: row.try_get("received_vnd")?,
            version: row.try_get("version")?,
        })
    }
}

struct BillableOrderRow {
    order_id: Uuid,
    patient_id: Uuid,
    patient_code: String,
    patient_name: String,
    status: String,
    order_date: NaiveDate,
    total_vnd: i64,
}

impl<'r> FromRow<'r, PgRow> for BillableOrderRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            order_id: row.try_get("order_id")?,
            patient_id: row.try_get("patient_id")?,
            patient_code: row.try_get("patient_code")?,
            patient_name: row.try_get("patient_name")?,
            status: row.try_get("status")?,
            order_date: row.try_get("order_date")?,
            total_vnd: row.try_get("total_vnd")?,
        })
    }
}

struct OrderForInvoiceRow {
    id: Uuid,
    patient_id: Uuid,
    order_date: NaiveDate,
    total_vnd: i64,
}

impl<'r> FromRow<'r, PgRow> for OrderForInvoiceRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            patient_id: row.try_get("patient_id")?,
            order_date: row.try_get("order_date")?,
            total_vnd: row.try_get("total_vnd")?,
        })
    }
}

struct PaymentJoinedRow {
    id: Uuid,
    idempotency_key: String,
    invoice_id: Uuid,
    invoice_number: String,
    patient_code: String,
    amount_vnd: i64,
    method: String,
    paid_on: NaiveDate,
    created_at: DateTime<Utc>,
}

impl<'r> FromRow<'r, PgRow> for PaymentJoinedRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            idempotency_key: row.try_get("idempotency_key")?,
            invoice_id: row.try_get("invoice_id")?,
            invoice_number: row.try_get("invoice_number")?,
            patient_code: row.try_get("patient_code")?,
            amount_vnd: row.try_get("amount_vnd")?,
            method: row.try_get("method")?,
            paid_on: row.try_get("paid_on")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

struct PaymentRow {
    id: Uuid,
    idempotency_key: String,
    invoice_id: Uuid,
    amount_vnd: i64,
    method: String,
    paid_on: NaiveDate,
    created_at: DateTime<Utc>,
}

impl<'r> FromRow<'r, PgRow> for PaymentRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            idempotency_key: row.try_get("idempotency_key")?,
            invoice_id: row.try_get("invoice_id")?,
            amount_vnd: row.try_get("amount_vnd")?,
            method: row.try_get("method")?,
            paid_on: row.try_get("paid_on")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

struct NotificationRow {
    id: Uuid,
    payment_id: Uuid,
    invoice_id: Uuid,
    title: String,
    body: String,
    amount_vnd: i64,
    created_at: DateTime<Utc>,
    is_read: bool,
}

impl<'r> FromRow<'r, PgRow> for NotificationRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            payment_id: row.try_get("payment_id")?,
            invoice_id: row.try_get("invoice_id")?,
            title: row.try_get("title")?,
            body: row.try_get("body")?,
            amount_vnd: row.try_get("amount_vnd")?,
            created_at: row.try_get("created_at")?,
            is_read: row.try_get("is_read")?,
        })
    }
}

fn invoice_out(
    invoice: &InvoiceRow,
    patient_code: String,
    patient_name: String,
) -> DomainResult<InvoiceOut> {
    let source = InvoiceSource::from_str(&invoice.source).map_err(|_| {
        tracing::error!(source = %invoice.source, "invalid invoice source");
        DomainError::internal("Dữ liệu hóa đơn không hợp lệ.")
    })?;
    Ok(InvoiceOut {
        id: invoice.id,
        number: invoice.number.clone(),
        patient_id: invoice.patient_id,
        patient_code,
        patient_name,
        source,
        order_id: invoice.order_id,
        invoice_date: invoice.invoice_date,
        amount_vnd: invoice.amount_vnd,
        received_vnd: invoice.received_vnd,
        due_vnd: invoice.amount_vnd - invoice.received_vnd,
    })
}

fn payment_joined_to_out(row: PaymentJoinedRow, replayed: bool) -> DomainResult<PaymentOut> {
    let method = PaymentMethod::from_str(&row.method).map_err(|_| {
        tracing::error!(method = %row.method, "invalid payment method");
        DomainError::internal("Dữ liệu giao dịch không hợp lệ.")
    })?;
    Ok(PaymentOut {
        id: row.id,
        key: row.idempotency_key,
        invoice_id: row.invoice_id,
        invoice_number: row.invoice_number,
        patient_code: row.patient_code,
        amount_vnd: row.amount_vnd,
        method,
        paid_on: row.paid_on,
        created_at: to_vn(row.created_at),
        replayed,
    })
}

fn notification_out(row: NotificationRow) -> NotificationOut {
    NotificationOut {
        id: row.id,
        payment_id: row.payment_id,
        invoice_id: row.invoice_id,
        title: row.title,
        body: row.body,
        amount_vnd: row.amount_vnd,
        created_at: to_vn(row.created_at),
        read: row.is_read,
    }
}

// -------------------------------------------------------------------------------------- invoices

/// Filter parameters for [`list_invoices`].
#[derive(Debug, Clone)]
pub struct ListInvoicesFilter {
    pub due_only: bool,
    pub patient_id: Option<Uuid>,
    pub limit: i64,
    pub offset: i64,
}

impl Default for ListInvoicesFilter {
    fn default() -> Self {
        Self {
            due_only: false,
            patient_id: None,
            limit: 50,
            offset: 0,
        }
    }
}

/// Invoices, newest first. `due_only` keeps invoices with an open balance.
pub async fn list_invoices(
    db: &ClinicDb,
    ctx: &ActionContext,
    filter: &ListInvoicesFilter,
) -> DomainResult<Page<InvoiceOut>> {
    require_any(ctx, INVOICE_PERMISSIONS)?;
    validate_pagination(filter.limit, filter.offset)?;

    let mut tx = db.begin().await?;

    let total: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM clinic.invoice i
        JOIN clinic.patient p
          ON p.clinic_id = i.clinic_id AND p.id = i.patient_id
        WHERE i.clinic_id = $1
          AND (NOT $2::boolean OR i.received_vnd < i.amount_vnd)
          AND ($3::uuid IS NULL OR i.patient_id = $3)
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(filter.due_only)
    .bind(filter.patient_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let rows: Vec<InvoiceWithPatientRow> = sqlx::query_as(
        r#"
        SELECT
            i.id,
            i.number,
            i.patient_id,
            p.code AS patient_code,
            p.full_name AS patient_name,
            i.source,
            i.order_id,
            i.invoice_date,
            i.amount_vnd,
            i.received_vnd
        FROM clinic.invoice i
        JOIN clinic.patient p
          ON p.clinic_id = i.clinic_id AND p.id = i.patient_id
        WHERE i.clinic_id = $1
          AND (NOT $2::boolean OR i.received_vnd < i.amount_vnd)
          AND ($3::uuid IS NULL OR i.patient_id = $3)
        ORDER BY i.invoice_date DESC, i.created_at DESC, i.id
        LIMIT $4 OFFSET $5
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(filter.due_only)
    .bind(filter.patient_id)
    .bind(filter.limit)
    .bind(filter.offset)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    tx.commit().await.map_err(map_db_err)?;

    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let source = InvoiceSource::from_str(&row.source).map_err(|_| {
            tracing::error!(source = %row.source, "invalid invoice source");
            DomainError::internal("Dữ liệu hóa đơn không hợp lệ.")
        })?;
        items.push(InvoiceOut {
            id: row.id,
            number: row.number,
            patient_id: row.patient_id,
            patient_code: row.patient_code,
            patient_name: row.patient_name,
            source,
            order_id: row.order_id,
            invoice_date: row.invoice_date,
            amount_vnd: row.amount_vnd,
            received_vnd: row.received_vnd,
            due_vnd: row.amount_vnd - row.received_vnd,
        });
    }

    Ok(Page::new(items, total, filter.limit, filter.offset))
}

/// Quick orders with a positive total and no invoice yet, newest first.
pub async fn list_billable_orders(
    db: &ClinicDb,
    ctx: &ActionContext,
    limit: i64,
) -> DomainResult<Vec<BillableOrderOut>> {
    require_any(ctx, INVOICE_PERMISSIONS)?;

    let mut tx = db.begin().await?;
    let rows: Vec<BillableOrderRow> = sqlx::query_as(
        r#"
        SELECT
            o.id AS order_id,
            o.patient_id,
            p.code AS patient_code,
            p.full_name AS patient_name,
            o.status,
            o.order_date,
            o.total_vnd
        FROM clinic."order" o
        JOIN clinic.patient p
          ON p.clinic_id = o.clinic_id AND p.id = o.patient_id
        WHERE o.clinic_id = $1
          AND o.invoice_id IS NULL
          AND o.total_vnd > 0
        ORDER BY o.created_at DESC, o.id
        LIMIT $2
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;
    tx.commit().await.map_err(map_db_err)?;

    Ok(rows
        .into_iter()
        .map(|r| BillableOrderOut {
            order_id: r.order_id,
            patient_id: r.patient_id,
            patient_code: r.patient_code,
            patient_name: r.patient_name,
            status: r.status,
            order_date: r.order_date,
            total_vnd: r.total_vnd,
        })
        .collect())
}

/// Raise the invoice for a quick order once; asking again returns the existing invoice.
///
/// Updates `clinic."order".invoice_id` WITHOUT incrementing `version` so an open cashier draft
/// does not become stale.
pub async fn create_for_order(
    db: &ClinicDb,
    ctx: &ActionContext,
    payload: InvoiceFromOrder,
) -> DomainResult<InvoiceOut> {
    require(ctx, Permission::FinanceCollect)?;

    let mut tx = db.begin().await?;

    let order: Option<OrderForInvoiceRow> = sqlx::query_as(
        r#"
        SELECT id, patient_id, order_date, total_vnd
        FROM clinic."order"
        WHERE id = $1
          AND clinic_id = $2
        FOR UPDATE
        "#,
    )
    .bind(payload.order_id)
    .bind(ctx.clinic_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;
    let order = order.ok_or_else(|| not_found("đơn"))?;

    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, order.patient_id).await?;

    let existing: Option<InvoiceRow> = sqlx::query_as(
        r#"
        SELECT
            id, number, patient_id, source, order_id, invoice_date,
            amount_vnd, received_vnd, version
        FROM clinic.invoice
        WHERE order_id = $1
          AND clinic_id = $2
        LIMIT 1
        "#,
    )
    .bind(order.id)
    .bind(ctx.clinic_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    if let Some(existing_inv) = existing {
        tx.commit().await.map_err(map_db_err)?;
        return invoice_out(&existing_inv, patient.code, patient.full_name);
    }

    if order.total_vnd <= 0 {
        return Err(DomainError::validation_failed(ORDER_WITHOUT_VALUE_MESSAGE));
    }

    let inv_id = Uuid::new_v4();
    let inv_number = invoice_number(order.order_date);
    let invoice: InvoiceRow = sqlx::query_as(
        r#"
        INSERT INTO clinic.invoice (
            id, clinic_id, number, patient_id, source, order_id,
            amount_vnd, received_vnd, invoice_date, created_by
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, 0, $8, $9)
        RETURNING
            id, number, patient_id, source, order_id, invoice_date,
            amount_vnd, received_vnd, version
        "#,
    )
    .bind(inv_id)
    .bind(ctx.clinic_id)
    .bind(&inv_number)
    .bind(order.patient_id)
    .bind(InvoiceSource::Order.as_str())
    .bind(order.id)
    .bind(order.total_vnd)
    .bind(order.order_date)
    .bind(ctx.actor_user_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_db_err)?;

    // Intentionally does NOT bump clinic."order".version (preserves open cashier draft).
    sqlx::query(
        r#"
        UPDATE clinic."order"
        SET invoice_id = $1
        WHERE id = $2
          AND clinic_id = $3
        "#,
    )
    .bind(invoice.id)
    .bind(order.id)
    .bind(ctx.clinic_id)
    .execute(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let mut details = JsonObject::new();
    details.insert("order_id".to_string(), json!(order.id.to_string()));
    details.insert("amount_vnd".to_string(), json!(invoice.amount_vnd));
    audit::record(
        &mut tx,
        ctx,
        "finance.invoice.create",
        "invoice",
        Some(&invoice.id.to_string()),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    invoice_out(&invoice, patient.code, patient.full_name)
}

// -------------------------------------------------------------------------------------- receipts

async fn same_receipt(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    payload: &PaymentCreate,
) -> DomainResult<Option<PaymentOut>> {
    let found: Option<PaymentJoinedRow> = sqlx::query_as(
        r#"
        SELECT
            pm.id,
            pm.idempotency_key,
            pm.invoice_id,
            inv.number AS invoice_number,
            pt.code AS patient_code,
            pm.amount_vnd,
            pm.method,
            pm.paid_on,
            pm.created_at
        FROM clinic.payment pm
        JOIN clinic.invoice inv
          ON inv.clinic_id = pm.clinic_id AND inv.id = pm.invoice_id
        JOIN clinic.patient pt
          ON pt.clinic_id = pm.clinic_id AND pt.id = pm.patient_id
        WHERE pm.clinic_id = $1
          AND pm.idempotency_key = $2
        LIMIT 1
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(&payload.id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let Some(row) = found else {
        return Ok(None);
    };

    if row.invoice_id != payload.invoice_id
        || row.amount_vnd != payload.amount_vnd
        || row.method != payload.method.as_str()
    {
        return Err(DomainError::new(
            ErrorCode::DuplicateRequest,
            domain::KEY_REUSED_MESSAGE,
        ));
    }

    Ok(Some(payment_joined_to_out(row, true)?))
}

/// Record a receipt on an invoice (idempotent on `payload.id`).
///
/// Updates invoice balance, inserts the payment inside a Postgres `SAVEPOINT`, writes the owner
/// notification, syncs the linked order payment state, and appends an audit row in one transaction.
pub async fn record_payment(
    db: &ClinicDb,
    ctx: &ActionContext,
    payload: PaymentCreate,
) -> DomainResult<PaymentOut> {
    require(ctx, Permission::FinanceCollect)?;

    let key_len = payload.id.chars().count();
    if !(MIN_KEY_CHARS..=MAX_KEY_CHARS).contains(&key_len) {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    if !(1..=MAX_VND).contains(&payload.amount_vnd) {
        return Err(DomainError::validation_failed(
            domain::INVALID_AMOUNT_MESSAGE,
        ));
    }

    let mut tx = db.begin().await?;

    if let Some(replay) = same_receipt(&mut tx, ctx, &payload).await? {
        tx.commit().await.map_err(map_db_err)?;
        return Ok(replay);
    }

    let invoice: Option<InvoiceRow> = sqlx::query_as(
        r#"
        SELECT
            id, number, patient_id, source, order_id, invoice_date,
            amount_vnd, received_vnd, version
        FROM clinic.invoice
        WHERE id = $1
          AND clinic_id = $2
        FOR UPDATE
        "#,
    )
    .bind(payload.invoice_id)
    .bind(ctx.clinic_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;
    let invoice = invoice.ok_or_else(|| not_found("hóa đơn"))?;

    // Check again after acquiring FOR UPDATE in case a concurrent retry committed while waiting.
    if let Some(replay) = same_receipt(&mut tx, ctx, &payload).await? {
        tx.commit().await.map_err(map_db_err)?;
        return Ok(replay);
    }

    if payload.amount_vnd > invoice.amount_vnd - invoice.received_vnd {
        return Err(DomainError::validation_failed(domain::OVERPAYMENT_MESSAGE));
    }

    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, invoice.patient_id).await?;
    let new_received = invoice.received_vnd + payload.amount_vnd;
    let paid_on = today_vn();
    let payment_id = Uuid::new_v4();

    // SAVEPOINT around the payment insert + invoice balance bump to catch concurrent key collisions.
    let payment = {
        let mut sp = tx.begin().await.map_err(map_db_err)?;

        let inv_res = sqlx::query(
            r#"
            UPDATE clinic.invoice
            SET received_vnd = $1,
                version = version + 1,
                updated_at = now()
            WHERE id = $2
              AND clinic_id = $3
              AND version = $4
            "#,
        )
        .bind(new_received)
        .bind(invoice.id)
        .bind(ctx.clinic_id)
        .bind(invoice.version)
        .execute(&mut *sp)
        .await
        .map_err(map_db_err)?;

        if inv_res.rows_affected() == 0 {
            return Err(version_conflict());
        }

        let insert_res: Result<PaymentRow, sqlx::Error> = sqlx::query_as(
            r#"
            INSERT INTO clinic.payment (
                id, clinic_id, idempotency_key, invoice_id, patient_id,
                amount_vnd, method, paid_on, received_by
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
            RETURNING
                id, idempotency_key, invoice_id, amount_vnd, method, paid_on, created_at
            "#,
        )
        .bind(payment_id)
        .bind(ctx.clinic_id)
        .bind(&payload.id)
        .bind(invoice.id)
        .bind(invoice.patient_id)
        .bind(payload.amount_vnd)
        .bind(payload.method.as_str())
        .bind(paid_on)
        .bind(ctx.actor_user_id)
        .fetch_one(&mut *sp)
        .await;

        let payment = match insert_res {
            Ok(row) => row,
            Err(err) => {
                let _ = sp.rollback().await;
                if is_unique_violation(&err) {
                    return Err(DomainError::new(
                        ErrorCode::DuplicateRequest,
                        domain::KEY_REUSED_MESSAGE,
                    ));
                }
                return Err(map_db_err(err));
            }
        };

        sp.commit().await.map_err(map_db_err)?;
        payment
    };

    let notification_body = format!(
        "{} · {} đ · {}",
        patient.code,
        domain::format_vnd(payment.amount_vnd),
        method_label(payload.method),
    );
    sqlx::query(
        r#"
        INSERT INTO clinic.finance_notification (
            id, clinic_id, payment_id, title, body, amount_vnd, invoice_id
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(ctx.clinic_id)
    .bind(payment.id)
    .bind(NOTIFICATION_TITLE)
    .bind(&notification_body)
    .bind(payment.amount_vnd)
    .bind(invoice.id)
    .execute(&mut *tx)
    .await
    .map_err(map_db_err)?;

    if let Some(order_id) = invoice.order_id {
        set_order_payment_state_tx(
            &mut tx,
            ctx,
            order_id,
            new_received,
            new_received >= invoice.amount_vnd,
            None,
        )
        .await?;
    }

    let mut details = JsonObject::new();
    details.insert("invoice_id".to_string(), json!(invoice.id.to_string()));
    details.insert("amount_vnd".to_string(), json!(payment.amount_vnd));
    details.insert("method".to_string(), json!(payment.method));
    details.insert("received_vnd".to_string(), json!(new_received));
    audit::record(
        &mut tx,
        ctx,
        "finance.payment.record",
        "payment",
        Some(&payment.id.to_string()),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;

    Ok(PaymentOut {
        id: payment.id,
        key: payment.idempotency_key,
        invoice_id: payment.invoice_id,
        invoice_number: invoice.number,
        patient_code: patient.code,
        amount_vnd: payment.amount_vnd,
        method: payload.method,
        paid_on: payment.paid_on,
        created_at: to_vn(payment.created_at),
        replayed: false,
    })
}

/// Receipts of a month by payment date, newest first ("Giao dịch trong kỳ").
pub async fn list_payments(
    db: &ClinicDb,
    ctx: &ActionContext,
    month: &str,
    limit: i64,
    offset: i64,
) -> DomainResult<Page<PaymentOut>> {
    require(ctx, Permission::FinanceRead)?;
    validate_pagination(limit, offset)?;
    let first = domain::parse_month(month).map_err(map_pure_domain_err)?;
    let after = domain::next_month_start(first);

    let mut tx = db.begin().await?;

    let total: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM clinic.payment pm
        JOIN clinic.invoice inv
          ON inv.clinic_id = pm.clinic_id AND inv.id = pm.invoice_id
        JOIN clinic.patient pt
          ON pt.clinic_id = pm.clinic_id AND pt.id = pm.patient_id
        WHERE pm.clinic_id = $1
          AND pm.paid_on >= $2
          AND pm.paid_on < $3
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(first)
    .bind(after)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let rows: Vec<PaymentJoinedRow> = sqlx::query_as(
        r#"
        SELECT
            pm.id,
            pm.idempotency_key,
            pm.invoice_id,
            inv.number AS invoice_number,
            pt.code AS patient_code,
            pm.amount_vnd,
            pm.method,
            pm.paid_on,
            pm.created_at
        FROM clinic.payment pm
        JOIN clinic.invoice inv
          ON inv.clinic_id = pm.clinic_id AND inv.id = pm.invoice_id
        JOIN clinic.patient pt
          ON pt.clinic_id = pm.clinic_id AND pt.id = pm.patient_id
        WHERE pm.clinic_id = $1
          AND pm.paid_on >= $2
          AND pm.paid_on < $3
        ORDER BY pm.paid_on DESC, pm.created_at DESC, pm.id
        LIMIT $4 OFFSET $5
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(first)
    .bind(after)
    .bind(limit)
    .bind(offset)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    tx.commit().await.map_err(map_db_err)?;

    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(payment_joined_to_out(row, false)?);
    }
    Ok(Page::new(items, total, limit, offset))
}

// --------------------------------------------------------------------------------- notifications

/// Owner's payment notifications, newest first (latest 100 by default).
pub async fn list_notifications(
    db: &ClinicDb,
    ctx: &ActionContext,
    limit: i64,
) -> DomainResult<Vec<NotificationOut>> {
    require(ctx, Permission::FinanceNotifications)?;

    let mut tx = db.begin().await?;
    let rows: Vec<NotificationRow> = sqlx::query_as(
        r#"
        SELECT id, payment_id, invoice_id, title, body, amount_vnd, created_at, is_read
        FROM clinic.finance_notification
        WHERE clinic_id = $1
        ORDER BY created_at DESC, id
        LIMIT $2
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;
    tx.commit().await.map_err(map_db_err)?;

    Ok(rows.into_iter().map(notification_out).collect())
}

/// Mark one payment notification as read. Reading an already read notification changes nothing.
pub async fn mark_notification_read(
    db: &ClinicDb,
    ctx: &ActionContext,
    notification_id: Uuid,
) -> DomainResult<NotificationOut> {
    require(ctx, Permission::FinanceNotifications)?;

    let mut tx = db.begin().await?;
    let row: Option<NotificationRow> = sqlx::query_as(
        r#"
        SELECT id, payment_id, invoice_id, title, body, amount_vnd, created_at, is_read
        FROM clinic.finance_notification
        WHERE id = $1
          AND clinic_id = $2
        FOR UPDATE
        "#,
    )
    .bind(notification_id)
    .bind(ctx.clinic_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;
    let mut row = row.ok_or_else(|| not_found("thông báo"))?;

    if !row.is_read {
        row = sqlx::query_as(
            r#"
            UPDATE clinic.finance_notification
            SET is_read = TRUE,
                read_at = $1
            WHERE id = $2
              AND clinic_id = $3
            RETURNING id, payment_id, invoice_id, title, body, amount_vnd, created_at, is_read
            "#,
        )
        .bind(now_utc())
        .bind(row.id)
        .bind(ctx.clinic_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_db_err)?;

        let mut details = JsonObject::new();
        details.insert("payment_id".to_string(), json!(row.payment_id.to_string()));
        audit::record(
            &mut tx,
            ctx,
            "finance.notification.read",
            "finance_notification",
            Some(&row.id.to_string()),
            Some(details),
        )
        .await?;
    }

    tx.commit().await.map_err(map_db_err)?;
    Ok(notification_out(row))
}
