//! Axum router for Finance PB02 (`/finance/*`), mounted under `/api/v1`.
//!
//! Matches 100% of the 17 endpoints, HTTP methods, query/path/body schemas, status codes,
//! response headers, and DTOs in `pema/api/routers/finance.py`.

use axum::extract::State;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use crm_auth_http::{AppJson, AppPath, AppQuery, AuthCtx, CrmHttpState};
use crm_contracts::common::Page;
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::finance::{
    BillableOrderOut, EntryCreate, EntryOut, EntryVoid, FinanceDoctorOut, FinanceEntriesOut,
    FinanceOverviewOut, FinancePeriodOut, FinanceScope, InvoiceFromOrder, InvoiceOut,
    NotificationOut, PaymentCreate, PaymentOut, PeriodListOut, PeriodPay,
};
use crm_db_core::ClinicDb;
use serde::Deserialize;
use uuid::Uuid;

use crate::finance;
use crate::finance_cash::{self, ListInvoicesFilter};

fn default_page_limit() -> i64 {
    50
}

/// Query parameters for `GET /api/v1/finance/overview`, `GET /api/v1/finance/entries`,
/// and `GET /api/v1/finance/export`.
#[derive(Debug, Deserialize)]
pub struct FinanceMonthScopeQuery {
    pub month: String,
    #[serde(default)]
    pub scope: Option<FinanceScope>,
}

/// Query parameters for `GET /api/v1/finance/invoices`.
#[derive(Debug, Deserialize)]
pub struct ListInvoicesQuery {
    #[serde(default)]
    pub due_only: bool,
    #[serde(default)]
    pub patient_id: Option<Uuid>,
    #[serde(default = "default_page_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

/// Query parameters for `GET /api/v1/finance/payments`.
#[derive(Debug, Deserialize)]
pub struct ListPaymentsQuery {
    pub month: String,
    #[serde(default = "default_page_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

/// Finance PB02 Axum router (17 routes, relative paths mounted under `/api/v1`).
pub fn router() -> Router<CrmHttpState> {
    Router::new()
        .route("/finance/overview", get(overview_handler))
        .route(
            "/finance/entries",
            get(list_entries_handler).post(create_entry_handler),
        )
        .route("/finance/entries/:entry_id/approve", post(approve_entry_handler))
        .route("/finance/entries/:entry_id/void", post(void_entry_handler))
        .route("/finance/performers", get(list_performers_handler))
        .route("/finance/periods", get(list_periods_handler))
        .route("/finance/periods/:month/close", post(close_period_handler))
        .route("/finance/periods/:month/pay", post(pay_period_handler))
        .route("/finance/export", get(export_csv_handler))
        .route("/finance/invoices", get(list_invoices_handler))
        .route("/finance/billable-orders", get(list_billable_orders_handler))
        .route(
            "/finance/invoices/from-order",
            post(create_invoice_for_order_handler),
        )
        .route(
            "/finance/payments",
            get(list_payments_handler).post(record_payment_handler),
        )
        .route("/finance/notifications", get(list_notifications_handler))
        .route(
            "/finance/notifications/:notification_id/read",
            post(read_notification_handler),
        )
}

// ===== Procedures, commission table, periods, and CSV export =====

async fn overview_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppQuery(query): AppQuery<FinanceMonthScopeQuery>,
) -> DomainResult<Json<FinanceOverviewOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = finance::overview(&db, &ctx, &query.month, query.scope)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn list_entries_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppQuery(query): AppQuery<FinanceMonthScopeQuery>,
) -> DomainResult<Json<FinanceEntriesOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = finance::list_entries(&db, &ctx, &query.month, query.scope)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn create_entry_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(body): AppJson<EntryCreate>,
) -> DomainResult<(StatusCode, Json<EntryOut>)> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = finance::create_entry(&db, &ctx, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok((StatusCode::CREATED, Json(out)))
}

async fn approve_entry_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(entry_id): AppPath<Uuid>,
) -> DomainResult<Json<EntryOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = finance::approve_entry(&db, &ctx, entry_id)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn void_entry_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(entry_id): AppPath<Uuid>,
    AppJson(body): AppJson<EntryVoid>,
) -> DomainResult<Json<EntryOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = finance::void_entry(&db, &ctx, entry_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn list_performers_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
) -> DomainResult<Json<Vec<FinanceDoctorOut>>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = finance::list_performers(&db, &ctx)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn list_periods_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
) -> DomainResult<Json<PeriodListOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = finance::list_periods(&db, &ctx)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn close_period_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(month): AppPath<String>,
) -> DomainResult<Json<FinancePeriodOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = finance::close_period(&db, &ctx, &month)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn pay_period_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(month): AppPath<String>,
    AppJson(body): AppJson<PeriodPay>,
) -> DomainResult<Json<FinancePeriodOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = finance::pay_period(&db, &ctx, &month, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn export_csv_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppQuery(query): AppQuery<FinanceMonthScopeQuery>,
) -> DomainResult<Response> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let csv_text = finance::export_csv(&db, &ctx, &query.month, query.scope)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;

    let disposition = HeaderValue::from_str(&format!(
        "attachment; filename=\"Pema-tien-thu-thuat-{}.csv\"",
        query.month
    ))
    .map_err(|_| {
        DomainError::internal("Không thể tạo tiêu đề tải xuống CSV.")
            .with_request_id(ctx.request_id.clone())
    })?;

    Ok((
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/csv; charset=utf-8"),
            ),
            (header::CONTENT_DISPOSITION, disposition),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        csv_text,
    )
        .into_response())
}

// ===== Invoices, receipts, and notifications =====

async fn list_invoices_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppQuery(query): AppQuery<ListInvoicesQuery>,
) -> DomainResult<Json<Page<InvoiceOut>>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let filter = ListInvoicesFilter {
        due_only: query.due_only,
        patient_id: query.patient_id,
        limit: query.limit,
        offset: query.offset,
    };
    let out = finance_cash::list_invoices(&db, &ctx, &filter)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn list_billable_orders_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
) -> DomainResult<Json<Vec<BillableOrderOut>>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = finance_cash::list_billable_orders(&db, &ctx, 50)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn create_invoice_for_order_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(body): AppJson<InvoiceFromOrder>,
) -> DomainResult<(StatusCode, Json<InvoiceOut>)> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = finance_cash::create_for_order(&db, &ctx, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok((StatusCode::CREATED, Json(out)))
}

async fn list_payments_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppQuery(query): AppQuery<ListPaymentsQuery>,
) -> DomainResult<Json<Page<PaymentOut>>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = finance_cash::list_payments(&db, &ctx, &query.month, query.limit, query.offset)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn record_payment_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(body): AppJson<PaymentCreate>,
) -> DomainResult<(StatusCode, Json<PaymentOut>)> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let receipt = finance_cash::record_payment(&db, &ctx, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    let status = if receipt.replayed {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((status, Json(receipt)))
}

async fn list_notifications_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
) -> DomainResult<Json<Vec<NotificationOut>>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = finance_cash::list_notifications(&db, &ctx, 100)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn read_notification_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(notification_id): AppPath<Uuid>,
) -> DomainResult<Json<NotificationOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = finance_cash::mark_notification_read(&db, &ctx, notification_id)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}
