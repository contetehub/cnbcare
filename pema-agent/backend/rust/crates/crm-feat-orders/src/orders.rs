//! Quick orders: draft creation, draft updates with unpaid-invoice synchronization, doctor
//! approval, A5 print-sheet splitting by route, and staff preview of approved orders.
//!
//! 1:1 Rust port of `pema/clinic/actions/orders.py`.

use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::sync::LazyLock;

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use crm_auth_http::extractors::VALIDATION_FAILED_MESSAGE;
use crm_contracts::common::{to_vn, JsonObject, Page};
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::orders::{
    ApprovedOrderGroupOut, OrderApprove, OrderCreate, OrderItemIn, OrderItemOut, OrderOut,
    OrderPatientOut, OrderPrintOut, OrderRoute, OrderStatus, OrderSummaryOut, OrderUpdate,
    PRODUCT_CODE_PATTERN,
};
use crm_contracts::patients::Gender;
use crm_contracts::{is_role, require, require_any, ActionContext, Permission, Role};
use crm_db_core::{
    audit, check_version, doctor_scope_user_id, load_patient_tx, map_db_err, map_pure_domain_err,
    names_of, not_found, now_utc, require_patient_access, sync_order_invoice_tx, today_vn,
    ClinicDb, PatientRow, FREE_APPOINTMENT_STATUSES,
};
use crm_domain::orders::{
    compute_order_totals, is_valid_route, lines_are_complete, split_by_route,
    validate_lines_for_approval, LineLike, PricedLine, DRAFT_NOT_APPROVED_MESSAGE,
    NO_DIAGNOSIS_MESSAGE, UNRESOLVED,
};
use regex::Regex;
use serde_json::json;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgExecutor, Postgres, QueryBuilder, Row};
use uuid::Uuid;

use crate::catalog::{load_products, ProductRow};

/// Permissions allowed to read orders and print sheets.
pub const READ_PERMISSIONS: &[Permission] = &[Permission::OrderRead, Permission::OrderWrite];

pub const STALE_MESSAGE: &str = "Đơn đã thay đổi ở cửa sổ khác. Hãy mở lại.";
pub const ONLY_DRAFTS_MESSAGE: &str = "Chỉ được sửa đơn nháp còn tồn tại.";
pub const PAID_MESSAGE: &str = "Đơn đã thu tiền; không thể sửa.";
pub const CANNOT_APPROVE_MESSAGE: &str = "Đơn không thể duyệt.";
pub const WRONG_DOCTOR_MESSAGE: &str = "Bác sĩ duyệt phải là bác sĩ phụ trách đơn.";
pub const PICK_DOCTOR_MESSAGE: &str = "Chọn bác sĩ trong danh sách.";

static PRODUCT_CODE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(PRODUCT_CODE_PATTERN).expect("PRODUCT_CODE_PATTERN must compile")
});

/// Filter parameters for [`list_orders`].
#[derive(Debug, Clone)]
pub struct ListOrdersFilter {
    pub patient_id: Option<Uuid>,
    pub status: Option<OrderStatus>,
    pub limit: i64,
    pub offset: i64,
}

impl Default for ListOrdersFilter {
    fn default() -> Self {
        Self {
            patient_id: None,
            status: None,
            limit: 50,
            offset: 0,
        }
    }
}

#[derive(Debug, Clone)]
struct OrderRow {
    id: Uuid,
    patient_id: Uuid,
    doctor_id: Uuid,
    status: String,
    order_date: NaiveDate,
    diagnosis: String,
    note: String,
    total_vnd: i64,
    catalog_hash: Option<String>,
    reviewed_by: Option<Uuid>,
    reviewed_at: Option<DateTime<Utc>>,
    invoice_id: Option<Uuid>,
    received_vnd: i64,
    paid: bool,
    version: i32,
    created_at: DateTime<Utc>,
}

impl<'r> FromRow<'r, PgRow> for OrderRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            patient_id: row.try_get("patient_id")?,
            doctor_id: row.try_get("doctor_id")?,
            status: row.try_get("status")?,
            order_date: row.try_get("order_date")?,
            diagnosis: row.try_get("diagnosis")?,
            note: row.try_get("note")?,
            total_vnd: row.try_get("total_vnd")?,
            catalog_hash: row.try_get("catalog_hash")?,
            reviewed_by: row.try_get("reviewed_by")?,
            reviewed_at: row.try_get("reviewed_at")?,
            invoice_id: row.try_get("invoice_id")?,
            received_vnd: row.try_get("received_vnd")?,
            paid: row.try_get("paid")?,
            version: row.try_get("version")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

#[derive(Debug, Clone)]
struct OrderListDbRow {
    order: OrderRow,
    patient_code: String,
    patient_name: String,
}

impl<'r> FromRow<'r, PgRow> for OrderListDbRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            order: OrderRow::from_row(row)?,
            patient_code: row.try_get("patient_code")?,
            patient_name: row.try_get("patient_name")?,
        })
    }
}

#[derive(Debug, Clone)]
struct OrderItemRow {
    line_no: i32,
    product_code: String,
    name: String,
    source_type: String,
    unit: String,
    row_number: i32,
    catalog_route: String,
    route: String,
    route_reason: String,
    quantity: i32,
    unit_price_vnd: i64,
    usage: String,
    note: String,
}

impl<'r> FromRow<'r, PgRow> for OrderItemRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            line_no: row.try_get("line_no")?,
            product_code: row.try_get("product_code")?,
            name: row.try_get("name")?,
            source_type: row.try_get("source_type")?,
            unit: row.try_get("unit")?,
            row_number: row.try_get("row_number")?,
            catalog_route: row.try_get("catalog_route")?,
            route: row.try_get("route")?,
            route_reason: row.try_get("route_reason")?,
            quantity: row.try_get("quantity")?,
            unit_price_vnd: row.try_get("unit_price_vnd")?,
            usage: row.try_get("usage")?,
            note: row.try_get("note")?,
        })
    }
}

impl LineLike for OrderItemRow {
    fn route(&self) -> &str {
        &self.route
    }

    fn usage(&self) -> &str {
        &self.usage
    }
}

impl PricedLine for OrderItemRow {
    fn quantity(&self) -> i64 {
        i64::from(self.quantity)
    }

    fn unit_price_vnd(&self) -> i64 {
        self.unit_price_vnd
    }
}

#[derive(Clone)]
struct LineItemView(OrderItemOut);

impl LineLike for LineItemView {
    fn route(&self) -> &str {
        self.0.route.as_str()
    }

    fn usage(&self) -> &str {
        &self.0.usage
    }
}

struct ItemCountRow {
    order_id: Uuid,
    cnt: i64,
}

impl<'r> FromRow<'r, PgRow> for ItemCountRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            order_id: row.try_get("order_id")?,
            cnt: row.try_get("cnt")?,
        })
    }
}

// ------------------------------------------------------------------------------------------- helpers

fn is_editable(order: &OrderRow) -> bool {
    order.status == OrderStatus::Draft.as_str() && order.received_vnd == 0 && !order.paid
}

fn is_order_doctor(ctx: &ActionContext, order: &OrderRow) -> bool {
    is_role(ctx, &[Role::Doctor]) && ctx.actor_user_id == Some(order.doctor_id)
}

fn check_order_version(actual: i32, expected: i32) -> DomainResult<()> {
    check_version(actual, expected).map_err(|mut err| {
        err.message = STALE_MESSAGE.to_string();
        err
    })
}

fn age_years(birth: Option<NaiveDate>) -> Option<i32> {
    let birth = birth?;
    let today = today_vn();
    let before_birthday = i32::from((today.month(), today.day()) < (birth.month(), birth.day()));
    Some(today.year() - birth.year() - before_birthday)
}

fn validate_items_input(items: &[OrderItemIn]) -> DomainResult<()> {
    if items.is_empty() || items.len() > 200 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    for item in items {
        if !PRODUCT_CODE_RE.is_match(&item.product_code)
            || !(1..=9999).contains(&item.quantity)
            || item.route_reason.chars().count() > 500
            || item.usage.chars().count() > 2000
            || item.note.chars().count() > 1000
        {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    Ok(())
}

fn validate_order_texts(diagnosis: &str, note: &str) -> DomainResult<()> {
    if diagnosis.chars().count() > 2000 || note.chars().count() > 2000 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    Ok(())
}

fn item_out(row: &OrderItemRow) -> DomainResult<OrderItemOut> {
    let catalog_route = OrderRoute::from_str(&row.catalog_route).map_err(|_| {
        tracing::error!(route = %row.catalog_route, "invalid catalog_route in clinic.order_item");
        DomainError::internal("Dữ liệu dòng đơn không hợp lệ.")
    })?;
    let route = OrderRoute::from_str(&row.route).map_err(|_| {
        tracing::error!(route = %row.route, "invalid route in clinic.order_item");
        DomainError::internal("Dữ liệu dòng đơn không hợp lệ.")
    })?;
    Ok(OrderItemOut {
        line_no: row.line_no,
        product_code: row.product_code.clone(),
        name: row.name.clone(),
        source_type: row.source_type.clone(),
        unit: row.unit.clone(),
        catalog_route,
        route,
        route_reason: row.route_reason.clone(),
        quantity: row.quantity,
        unit_price_vnd: row.unit_price_vnd,
        usage: row.usage.clone(),
        note: row.note.clone(),
    })
}

fn order_summary_out(
    order: &OrderRow,
    patient_code: &str,
    patient_name: &str,
    names: &HashMap<Uuid, String>,
    item_count: i64,
) -> DomainResult<OrderSummaryOut> {
    let status = OrderStatus::from_str(&order.status).map_err(|_| {
        tracing::error!(status = %order.status, "invalid order status in clinic.order");
        DomainError::internal("Dữ liệu đơn không hợp lệ.")
    })?;
    Ok(OrderSummaryOut {
        id: order.id,
        patient_id: order.patient_id,
        patient_code: patient_code.to_string(),
        patient_name: patient_name.to_string(),
        doctor_id: order.doctor_id,
        doctor_name: names.get(&order.doctor_id).cloned().unwrap_or_default(),
        status,
        order_date: order.order_date,
        item_count,
        total_vnd: order.total_vnd,
        reviewed_by_name: order.reviewed_by.and_then(|id| names.get(&id).cloned()),
        reviewed_at: order.reviewed_at.map(to_vn),
        created_at: to_vn(order.created_at),
        version: order.version,
    })
}

async fn load_order_items_tx<'e, E>(
    executor: E,
    clinic_id: Uuid,
    order_id: Uuid,
) -> DomainResult<Vec<OrderItemRow>>
where
    E: PgExecutor<'e>,
{
    sqlx::query_as(
        r#"
        SELECT
            line_no, product_code, name, source_type, unit, row_number,
            catalog_route, route, route_reason, quantity, unit_price_vnd, usage, note
        FROM clinic.order_item
        WHERE clinic_id = $1
          AND order_id = $2
        ORDER BY line_no ASC
        "#,
    )
    .bind(clinic_id)
    .bind(order_id)
    .fetch_all(executor)
    .await
    .map_err(map_db_err)
}

async fn load_order_tx(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    ctx: &ActionContext,
    order_id: Uuid,
) -> DomainResult<OrderRow> {
    let row: Option<OrderRow> = sqlx::query_as(
        r#"
        SELECT
            id, patient_id, doctor_id, status, order_date, diagnosis, note,
            total_vnd, catalog_hash, reviewed_by, reviewed_at, invoice_id,
            received_vnd, paid, version, created_at
        FROM clinic."order"
        WHERE id = $1
          AND clinic_id = $2
        "#,
    )
    .bind(order_id)
    .bind(ctx.clinic_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let order = row.ok_or_else(|| not_found("đơn"))?;
    if !is_order_doctor(ctx, &order) {
        require_patient_access(&mut **tx, ctx, order.patient_id).await?;
    }
    Ok(order)
}

async fn resolve_doctor_tx<'e, E>(
    executor: E,
    clinic_id: Uuid,
    doctor_id: Option<Uuid>,
) -> DomainResult<Uuid>
where
    E: PgExecutor<'e>,
{
    let Some(did) = doctor_id else {
        return Err(DomainError::validation_failed(PICK_DOCTOR_MESSAGE));
    };

    let found: Option<Uuid> = sqlx::query_scalar(
        r#"
        SELECT id
        FROM clinic.user_account
        WHERE clinic_id = $1
          AND id = $2
          AND role = $3
          AND active IS TRUE
        "#,
    )
    .bind(clinic_id)
    .bind(did)
    .bind(Role::Doctor.as_str())
    .fetch_optional(executor)
    .await
    .map_err(map_db_err)?;

    found.ok_or_else(|| DomainError::validation_failed(PICK_DOCTOR_MESSAGE))
}

fn build_lines(
    items: &[OrderItemIn],
    products: &HashMap<String, ProductRow>,
    previous: &HashMap<String, OrderItemRow>,
) -> DomainResult<Vec<OrderItemRow>> {
    let mut lines = Vec::with_capacity(items.len());
    for (idx, line) in items.iter().enumerate() {
        let index = idx + 1;
        let code = line.product_code.trim().to_uppercase();
        let product = products.get(&code);
        let before = previous.get(&code);
        if product.is_none() && before.is_none() {
            return Err(DomainError::validation_failed(format!(
                "Dòng {index}: chọn sản phẩm từ catalog."
            )));
        }

        let catalog_route = if let Some(b) = before {
            b.catalog_route.clone()
        } else if let Some(p) = product {
            p.route.clone()
        } else {
            UNRESOLVED.to_string()
        };

        let route = line
            .route
            .map(|r| r.as_str().to_string())
            .unwrap_or_else(|| catalog_route.clone());
        if !is_valid_route(&route) {
            return Err(DomainError::validation_failed(format!(
                "Dòng {index}: phân loại không hợp lệ."
            )));
        }

        let reason = line.route_reason.trim().to_string();
        if route != catalog_route && reason.is_empty() {
            return Err(DomainError::validation_failed(format!(
                "Dòng {index}: ghi lý do thay đổi phân loại."
            )));
        }

        let (name, source_type, unit, row_number, unit_price_vnd) = if let Some(b) = before {
            (
                b.name.clone(),
                b.source_type.clone(),
                b.unit.clone(),
                b.row_number,
                b.unit_price_vnd,
            )
        } else if let Some(p) = product {
            (
                p.name.clone(),
                p.source_type.clone(),
                p.unit.clone(),
                p.row_number,
                p.price_vnd,
            )
        } else {
            return Err(DomainError::validation_failed(format!(
                "Dòng {index}: chọn sản phẩm từ catalog."
            )));
        };

        lines.push(OrderItemRow {
            line_no: index as i32,
            product_code: code,
            name,
            source_type,
            unit,
            row_number,
            catalog_route,
            route,
            route_reason: reason,
            quantity: line.quantity,
            unit_price_vnd,
            usage: line.usage.trim().to_string(),
            note: line.note.trim().to_string(),
        });
    }
    Ok(lines)
}

fn last_catalog_hash(
    products: &HashMap<String, ProductRow>,
    lines: &[OrderItemRow],
) -> Option<String> {
    let mut hashes: Vec<String> = lines
        .iter()
        .filter_map(|line| products.get(&line.product_code))
        .map(|p| p.catalog_hash.clone())
        .collect::<HashSet<String>>()
        .into_iter()
        .collect();
    hashes.sort();
    hashes.pop()
}

async fn insert_order_items_tx(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    clinic_id: Uuid,
    order_id: Uuid,
    lines: &[OrderItemRow],
) -> DomainResult<()> {
    for line in lines {
        sqlx::query(
            r#"
            INSERT INTO clinic.order_item (
                id, clinic_id, order_id, line_no, product_code, name, source_type, unit,
                row_number, catalog_route, route, route_reason, quantity, unit_price_vnd,
                usage, note
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)
            "#,
        )
        .bind(Uuid::new_v4())
        .bind(clinic_id)
        .bind(order_id)
        .bind(line.line_no)
        .bind(&line.product_code)
        .bind(&line.name)
        .bind(&line.source_type)
        .bind(&line.unit)
        .bind(line.row_number)
        .bind(&line.catalog_route)
        .bind(&line.route)
        .bind(&line.route_reason)
        .bind(line.quantity)
        .bind(line.unit_price_vnd)
        .bind(&line.usage)
        .bind(&line.note)
        .execute(&mut **tx)
        .await
        .map_err(map_db_err)?;
    }
    Ok(())
}

async fn build_order_out_tx(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    ctx: &ActionContext,
    order: &OrderRow,
    patient_opt: Option<&PatientRow>,
    items_opt: Option<&[OrderItemRow]>,
) -> DomainResult<OrderOut> {
    let loaded_patient: PatientRow;
    let patient = match patient_opt {
        Some(p) => p,
        None => {
            loaded_patient = load_patient_tx(&mut **tx, ctx.clinic_id, order.patient_id).await?;
            &loaded_patient
        }
    };

    let loaded_items: Vec<OrderItemRow>;
    let rows = match items_opt {
        Some(list) => list,
        None => {
            loaded_items = load_order_items_tx(&mut **tx, ctx.clinic_id, order.id).await?;
            &loaded_items
        }
    };

    let wanted: Vec<Uuid> = [Some(order.doctor_id), order.reviewed_by]
        .into_iter()
        .flatten()
        .collect();
    let names = names_of(&mut **tx, ctx.clinic_id, wanted).await?;

    let mut views = Vec::with_capacity(rows.len());
    for r in rows {
        views.push(item_out(r)?);
    }
    let unresolved_count = rows.iter().filter(|r| r.route == UNRESOLVED).count() as i64;
    let ready_to_approve = !order.diagnosis.trim().is_empty() && lines_are_complete(rows);
    let summary = order_summary_out(
        order,
        &patient.code,
        &patient.full_name,
        &names,
        rows.len() as i64,
    )?;

    Ok(OrderOut {
        id: summary.id,
        patient_id: summary.patient_id,
        patient_code: summary.patient_code,
        patient_name: summary.patient_name,
        doctor_id: summary.doctor_id,
        doctor_name: summary.doctor_name,
        status: summary.status,
        order_date: summary.order_date,
        item_count: summary.item_count,
        total_vnd: summary.total_vnd,
        reviewed_by_name: summary.reviewed_by_name,
        reviewed_at: summary.reviewed_at,
        created_at: summary.created_at,
        version: summary.version,
        diagnosis: order.diagnosis.clone(),
        note: order.note.clone(),
        items: views,
        received_vnd: order.received_vnd,
        paid: order.paid,
        invoice_id: order.invoice_id,
        editable: is_editable(order),
        unresolved_count,
        ready_to_approve,
    })
}

// ------------------------------------------------------------------------------------------- actions

/// Create a draft order from catalog products (`Permission::OrderWrite`).
pub async fn create_draft(
    db: &ClinicDb,
    ctx: &ActionContext,
    payload: OrderCreate,
) -> DomainResult<OrderOut> {
    require(ctx, Permission::OrderWrite)?;
    validate_order_texts(&payload.diagnosis, &payload.note)?;
    validate_items_input(&payload.items)?;

    let mut tx = db.begin().await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, payload.patient_id).await?;
    require_patient_access(&mut *tx, ctx, patient.id).await?;

    let product_list = load_products(&mut *tx, ctx.clinic_id, true).await?;
    let products: HashMap<String, ProductRow> = product_list
        .into_iter()
        .map(|p| (p.code.clone(), p))
        .collect();

    let doctor_id =
        resolve_doctor_tx(&mut *tx, ctx.clinic_id, payload.doctor_id.or(patient.doctor_id)).await?;
    let lines = build_lines(&payload.items, &products, &HashMap::new())?;
    let totals = compute_order_totals(&lines).map_err(map_pure_domain_err)?;
    let catalog_hash = last_catalog_hash(&products, &lines);
    let order_id = Uuid::new_v4();
    let diagnosis = payload.diagnosis.trim().to_string();
    let note = payload.note.trim().to_string();
    let order_date = today_vn();

    let order: OrderRow = sqlx::query_as(
        r#"
        INSERT INTO clinic."order" (
            id, clinic_id, patient_id, doctor_id, status, order_date, diagnosis, note,
            total_vnd, catalog_hash, created_by, version
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 1)
        RETURNING
            id, patient_id, doctor_id, status, order_date, diagnosis, note,
            total_vnd, catalog_hash, reviewed_by, reviewed_at, invoice_id,
            received_vnd, paid, version, created_at
        "#,
    )
    .bind(order_id)
    .bind(ctx.clinic_id)
    .bind(patient.id)
    .bind(doctor_id)
    .bind(OrderStatus::Draft.as_str())
    .bind(order_date)
    .bind(&diagnosis)
    .bind(&note)
    .bind(totals.total_vnd)
    .bind(&catalog_hash)
    .bind(ctx.actor_user_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_db_err)?;

    insert_order_items_tx(&mut tx, ctx.clinic_id, order.id, &lines).await?;

    let mut details = JsonObject::new();
    details.insert("patient_id".to_string(), json!(patient.id.to_string()));
    details.insert("item_count".to_string(), json!(lines.len()));
    details.insert("total_vnd".to_string(), json!(order.total_vnd));
    let entity_id = order.id.to_string();
    audit::record(
        &mut tx,
        ctx,
        "order.create_draft",
        "order",
        Some(&entity_id),
        Some(details),
    )
    .await?;

    let out = build_order_out_tx(&mut tx, ctx, &order, Some(&patient), Some(&lines)).await?;
    tx.commit().await.map_err(map_db_err)?;
    Ok(out)
}

/// Replace lines and fields on an unpaid draft order, syncing any linked unpaid invoice via
/// `crm_db_core::sync_order_invoice_tx` (`Permission::OrderWrite`).
pub async fn update_draft(
    db: &ClinicDb,
    ctx: &ActionContext,
    order_id: Uuid,
    payload: OrderUpdate,
) -> DomainResult<OrderOut> {
    require(ctx, Permission::OrderWrite)?;
    validate_order_texts(&payload.diagnosis, &payload.note)?;
    validate_items_input(&payload.items)?;

    let mut tx = db.begin().await?;
    let order = load_order_tx(&mut tx, ctx, order_id).await?;
    if order.status != OrderStatus::Draft.as_str() {
        return Err(DomainError::invalid_state(ONLY_DRAFTS_MESSAGE));
    }
    check_order_version(order.version, payload.version)?;

    let product_list = load_products(&mut *tx, ctx.clinic_id, true).await?;
    let products: HashMap<String, ProductRow> = product_list
        .into_iter()
        .map(|p| (p.code.clone(), p))
        .collect();

    let old_items = load_order_items_tx(&mut *tx, ctx.clinic_id, order.id).await?;
    let previous: HashMap<String, OrderItemRow> = old_items
        .into_iter()
        .map(|item| (item.product_code.clone(), item))
        .collect();

    let lines = build_lines(&payload.items, &products, &previous)?;
    let doctor_id =
        resolve_doctor_tx(&mut *tx, ctx.clinic_id, payload.doctor_id.or(Some(order.doctor_id)))
            .await?;

    if !is_editable(&order) {
        return Err(DomainError::invalid_state(PAID_MESSAGE));
    }

    let totals = compute_order_totals(&lines).map_err(map_pure_domain_err)?;
    let next_catalog_hash =
        last_catalog_hash(&products, &lines).or_else(|| order.catalog_hash.clone());
    let diagnosis = payload.diagnosis.trim().to_string();
    let note = payload.note.trim().to_string();

    sqlx::query(
        "DELETE FROM clinic.order_item WHERE clinic_id = $1 AND order_id = $2",
    )
    .bind(ctx.clinic_id)
    .bind(order.id)
    .execute(&mut *tx)
    .await
    .map_err(map_db_err)?;

    insert_order_items_tx(&mut tx, ctx.clinic_id, order.id, &lines).await?;

    let updated: Option<OrderRow> = sqlx::query_as(
        r#"
        UPDATE clinic."order"
        SET doctor_id = $1,
            diagnosis = $2,
            note = $3,
            total_vnd = $4,
            catalog_hash = $5,
            version = version + 1
        WHERE id = $6
          AND clinic_id = $7
          AND version = $8
        RETURNING
            id, patient_id, doctor_id, status, order_date, diagnosis, note,
            total_vnd, catalog_hash, reviewed_by, reviewed_at, invoice_id,
            received_vnd, paid, version, created_at
        "#,
    )
    .bind(doctor_id)
    .bind(&diagnosis)
    .bind(&note)
    .bind(totals.total_vnd)
    .bind(&next_catalog_hash)
    .bind(order.id)
    .bind(ctx.clinic_id)
    .bind(order.version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let updated = updated.ok_or_else(|| DomainError::version_conflict(STALE_MESSAGE))?;

    let invoice_synced =
        sync_order_invoice_tx(&mut tx, ctx.clinic_id, updated.invoice_id, updated.total_vnd)
            .await?;

    let mut details = JsonObject::new();
    details.insert("item_count".to_string(), json!(lines.len()));
    details.insert("total_vnd".to_string(), json!(updated.total_vnd));
    details.insert("version".to_string(), json!(updated.version));
    details.insert("invoice_synced".to_string(), json!(invoice_synced));
    let entity_id = updated.id.to_string();
    audit::record(
        &mut tx,
        ctx,
        "order.update_draft",
        "order",
        Some(&entity_id),
        Some(details),
    )
    .await?;

    let out = build_order_out_tx(&mut tx, ctx, &updated, None, Some(&lines)).await?;
    tx.commit().await.map_err(map_db_err)?;
    Ok(out)
}

/// Approve a draft order so its A5 sheets may be printed (`Permission::OrderApprove`).
///
/// Idempotent when already approved; enforces responsible-doctor check for `Role::Doctor`,
/// optimistic locking on `version`, complete line routes/usage, and non-empty diagnosis.
pub async fn approve(
    db: &ClinicDb,
    ctx: &ActionContext,
    order_id: Uuid,
    payload: OrderApprove,
) -> DomainResult<OrderOut> {
    require(ctx, Permission::OrderApprove)?;

    let mut tx = db.begin().await?;
    let order = load_order_tx(&mut tx, ctx, order_id).await?;
    if order.status == OrderStatus::Approved.as_str() {
        let out = build_order_out_tx(&mut tx, ctx, &order, None, None).await?;
        tx.commit().await.map_err(map_db_err)?;
        return Ok(out);
    }
    if order.status != OrderStatus::Draft.as_str() {
        return Err(DomainError::invalid_state(CANNOT_APPROVE_MESSAGE));
    }
    if is_role(ctx, &[Role::Doctor]) && ctx.actor_user_id != Some(order.doctor_id) {
        return Err(DomainError::forbidden(WRONG_DOCTOR_MESSAGE));
    }
    check_order_version(order.version, payload.version)?;

    let lines = load_order_items_tx(&mut *tx, ctx.clinic_id, order.id).await?;
    validate_lines_for_approval(&lines).map_err(map_pure_domain_err)?;
    if order.diagnosis.trim().is_empty() {
        return Err(DomainError::validation_failed(NO_DIAGNOSIS_MESSAGE));
    }

    let stamp = now_utc();
    let updated: Option<OrderRow> = sqlx::query_as(
        r#"
        UPDATE clinic."order"
        SET status = $1,
            reviewed_by = $2,
            reviewed_at = $3,
            version = version + 1
        WHERE id = $4
          AND clinic_id = $5
          AND version = $6
        RETURNING
            id, patient_id, doctor_id, status, order_date, diagnosis, note,
            total_vnd, catalog_hash, reviewed_by, reviewed_at, invoice_id,
            received_vnd, paid, version, created_at
        "#,
    )
    .bind(OrderStatus::Approved.as_str())
    .bind(ctx.actor_user_id)
    .bind(stamp)
    .bind(order.id)
    .bind(ctx.clinic_id)
    .bind(order.version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let updated = updated.ok_or_else(|| DomainError::version_conflict(STALE_MESSAGE))?;

    let mut details = JsonObject::new();
    details.insert("patient_id".to_string(), json!(updated.patient_id.to_string()));
    details.insert("item_count".to_string(), json!(lines.len()));
    details.insert("version".to_string(), json!(updated.version));
    let entity_id = updated.id.to_string();
    audit::record(
        &mut tx,
        ctx,
        "order.approve",
        "order",
        Some(&entity_id),
        Some(details),
    )
    .await?;

    let out = build_order_out_tx(&mut tx, ctx, &updated, None, Some(&lines)).await?;
    tx.commit().await.map_err(map_db_err)?;
    Ok(out)
}

/// Fetch one order with all its lines (`Permission::OrderRead` or `Permission::OrderWrite`).
pub async fn get_order(
    db: &ClinicDb,
    ctx: &ActionContext,
    order_id: Uuid,
) -> DomainResult<OrderOut> {
    require_any(ctx, READ_PERMISSIONS)?;

    let mut tx = db.begin().await?;
    let order = load_order_tx(&mut tx, ctx, order_id).await?;
    let out = build_order_out_tx(&mut tx, ctx, &order, None, None).await?;
    tx.commit().await.map_err(map_db_err)?;
    Ok(out)
}

fn push_order_filters<'a>(
    qb: &mut QueryBuilder<'a, Postgres>,
    ctx: &ActionContext,
    filter: &'a ListOrdersFilter,
) {
    qb.push(" WHERE o.clinic_id = ");
    qb.push_bind(ctx.clinic_id);

    if let Some(me) = doctor_scope_user_id(ctx) {
        qb.push(" AND (o.doctor_id = ");
        qb.push_bind(me);
        qb.push(" OR p.doctor_id = ");
        qb.push_bind(me);
        qb.push(
            " OR EXISTS (SELECT 1 FROM clinic.appointment a \
             WHERE a.clinic_id = p.clinic_id \
               AND a.patient_id = p.id \
               AND a.doctor_id = ",
        );
        qb.push_bind(me);
        qb.push(" AND NOT (a.status = ANY(");
        qb.push_bind(&FREE_APPOINTMENT_STATUSES[..]);
        qb.push("))))");
    }

    if let Some(patient_id) = filter.patient_id {
        qb.push(" AND o.patient_id = ");
        qb.push_bind(patient_id);
    }

    if let Some(status) = filter.status {
        qb.push(" AND o.status = ");
        qb.push_bind(status.as_str());
    }
}

/// Paginated list of orders newest first (`Permission::OrderRead` or `Permission::OrderWrite`).
pub async fn list_orders(
    db: &ClinicDb,
    ctx: &ActionContext,
    filter: &ListOrdersFilter,
) -> DomainResult<Page<OrderSummaryOut>> {
    require_any(ctx, READ_PERMISSIONS)?;
    if !(1..=200).contains(&filter.limit) || filter.offset < 0 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }

    let mut tx = db.begin().await?;

    let mut count_qb: QueryBuilder<'_, Postgres> = QueryBuilder::new(
        "SELECT COUNT(*) \
         FROM clinic.\"order\" o \
         JOIN clinic.patient p ON p.clinic_id = o.clinic_id AND p.id = o.patient_id",
    );
    push_order_filters(&mut count_qb, ctx, filter);
    let total: i64 = count_qb
        .build_query_scalar()
        .fetch_one(&mut *tx)
        .await
        .map_err(map_db_err)?;

    let mut list_qb: QueryBuilder<'_, Postgres> = QueryBuilder::new(
        "SELECT \
            o.id, o.patient_id, o.doctor_id, o.status, o.order_date, o.diagnosis, o.note, \
            o.total_vnd, o.catalog_hash, o.reviewed_by, o.reviewed_at, o.invoice_id, \
            o.received_vnd, o.paid, o.version, o.created_at, \
            p.code AS patient_code, p.full_name AS patient_name \
         FROM clinic.\"order\" o \
         JOIN clinic.patient p ON p.clinic_id = o.clinic_id AND p.id = o.patient_id",
    );
    push_order_filters(&mut list_qb, ctx, filter);
    list_qb.push(" ORDER BY o.created_at DESC, o.id ASC LIMIT ");
    list_qb.push_bind(filter.limit);
    list_qb.push(" OFFSET ");
    list_qb.push_bind(filter.offset);

    let rows: Vec<OrderListDbRow> = list_qb
        .build_query_as()
        .fetch_all(&mut *tx)
        .await
        .map_err(map_db_err)?;

    let order_ids: Vec<Uuid> = rows.iter().map(|r| r.order.id).collect();
    let mut item_counts: HashMap<Uuid, i64> = HashMap::with_capacity(order_ids.len());
    if !order_ids.is_empty() {
        let counted: Vec<ItemCountRow> = sqlx::query_as(
            r#"
            SELECT order_id, COUNT(*) AS cnt
            FROM clinic.order_item
            WHERE clinic_id = $1
              AND order_id = ANY($2)
            GROUP BY order_id
            "#,
        )
        .bind(ctx.clinic_id)
        .bind(&order_ids)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_db_err)?;
        for row in counted {
            item_counts.insert(row.order_id, row.cnt);
        }
    }

    let staff_ids: Vec<Uuid> = rows
        .iter()
        .flat_map(|r| [Some(r.order.doctor_id), r.order.reviewed_by])
        .flatten()
        .collect();
    let names = names_of(&mut *tx, ctx.clinic_id, staff_ids).await?;

    tx.commit().await.map_err(map_db_err)?;

    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let count = item_counts.get(&row.order.id).copied().unwrap_or(0);
        items.push(order_summary_out(
            &row.order,
            &row.patient_code,
            &row.patient_name,
            &names,
            count,
        )?);
    }

    Ok(Page::new(items, total, filter.limit, filter.offset))
}

/// Split an order's lines into A5 print sheets (`Đơn thuốc`, `Phiếu tư vấn`, `Không in`,
/// `Cần phân loại`). When `require_approved` is true, refuses drafts or incomplete orders.
pub async fn sheets(
    db: &ClinicDb,
    ctx: &ActionContext,
    order_id: Uuid,
    require_approved: bool,
) -> DomainResult<OrderPrintOut> {
    require_any(ctx, READ_PERMISSIONS)?;

    let mut tx = db.begin().await?;
    let order = load_order_tx(&mut tx, ctx, order_id).await?;
    let rows = load_order_items_tx(&mut *tx, ctx.clinic_id, order.id).await?;
    let complete = lines_are_complete(&rows);

    if require_approved {
        validate_lines_for_approval(&rows).map_err(map_pure_domain_err)?;
        if order.status != OrderStatus::Approved.as_str() {
            return Err(DomainError::invalid_state(DRAFT_NOT_APPROVED_MESSAGE));
        }
    }

    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, order.patient_id).await?;
    let out = build_order_out_tx(&mut tx, ctx, &order, Some(&patient), Some(&rows)).await?;
    tx.commit().await.map_err(map_db_err)?;

    let wrapped: Vec<LineItemView> = out.items.iter().cloned().map(LineItemView).collect();
    let split = split_by_route(&wrapped);
    let gender = Gender::from_str(&patient.gender).unwrap_or(Gender::Unknown);

    Ok(OrderPrintOut {
        order: out,
        patient: OrderPatientOut {
            code: patient.code,
            full_name: patient.full_name,
            age: age_years(patient.birth_date),
            gender,
        },
        prescription: split.prescription.into_iter().map(|w| w.0).collect(),
        consultation: split.consultation.into_iter().map(|w| w.0).collect(),
        excluded: split.excluded.into_iter().map(|w| w.0).collect(),
        unresolved: split.unresolved.into_iter().map(|w| w.0).collect(),
        printable: complete && order.status == OrderStatus::Approved.as_str(),
    })
}

/// Alias matching `pema/clinic/actions/orders.py::print_data`.
pub async fn print_data(
    db: &ClinicDb,
    ctx: &ActionContext,
    order_id: Uuid,
    require_approved: bool,
) -> DomainResult<OrderPrintOut> {
    sheets(db, ctx, order_id, require_approved).await
}

/// Approved orders of a patient grouped into `Đơn thuốc` and `Phiếu tư vấn` (staff preview).
pub async fn approved_for_patient(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
) -> DomainResult<Vec<ApprovedOrderGroupOut>> {
    require_any(ctx, READ_PERMISSIONS)?;

    let mut tx = db.begin().await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, patient_id).await?;
    require_patient_access(&mut *tx, ctx, patient.id).await?;

    let orders: Vec<OrderRow> = sqlx::query_as(
        r#"
        SELECT
            id, patient_id, doctor_id, status, order_date, diagnosis, note,
            total_vnd, catalog_hash, reviewed_by, reviewed_at, invoice_id,
            received_vnd, paid, version, created_at
        FROM clinic."order"
        WHERE clinic_id = $1
          AND patient_id = $2
          AND status = $3
        ORDER BY reviewed_at DESC, id ASC
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(patient_id)
    .bind(OrderStatus::Approved.as_str())
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let doctor_ids: Vec<Uuid> = orders.iter().map(|o| o.doctor_id).collect();
    let names = names_of(&mut *tx, ctx.clinic_id, doctor_ids).await?;

    let mut groups = Vec::with_capacity(orders.len());
    for order in orders {
        let rows = load_order_items_tx(&mut *tx, ctx.clinic_id, order.id).await?;
        let mut views = Vec::with_capacity(rows.len());
        for r in &rows {
            views.push(LineItemView(item_out(r)?));
        }
        let split = split_by_route(&views);
        groups.push(ApprovedOrderGroupOut {
            order_id: order.id,
            order_date: order.order_date,
            doctor_name: names.get(&order.doctor_id).cloned().unwrap_or_default(),
            diagnosis: order.diagnosis,
            note: order.note,
            prescription: split.prescription.into_iter().map(|w| w.0).collect(),
            consultation: split.consultation.into_iter().map(|w| w.0).collect(),
            approved_at: order.reviewed_at.map(to_vn),
        });
    }

    tx.commit().await.map_err(map_db_err)?;
    Ok(groups)
}
