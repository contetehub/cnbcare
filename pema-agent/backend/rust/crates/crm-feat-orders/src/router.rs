//! Axum router for product catalog (`/catalog/*`) and quick orders (`/orders/*`,
//! `/patients/:patient_id/approved-orders`), mounted under `/api/v1`.
//!
//! Matches 100% of HTTP methods, paths, query/body schemas, status codes, and DTOs in
//! `pema/api/routers/orders.py` and `openapi.json`.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use crm_auth_http::{AppJson, AppPath, AppQuery, AuthCtx, CrmHttpState};
use crm_contracts::common::Page;
use crm_contracts::errors::DomainResult;
use crm_contracts::orders::{
    ApprovedOrderGroupOut, CatalogSummaryOut, OrderApprove, OrderCreate, OrderOut, OrderPrintOut,
    OrderStatus, OrderSummaryOut, OrderUpdate, ProductOut,
};
use crm_db_core::ClinicDb;
use serde::Deserialize;
use uuid::Uuid;

use crate::catalog;
use crate::orders::{self, ListOrdersFilter};

fn default_catalog_limit() -> i64 {
    20
}

fn default_orders_limit() -> i64 {
    50
}

/// Query parameters for `GET /api/v1/catalog/products`.
#[derive(Debug, Deserialize)]
pub struct ListCatalogProductsQuery {
    #[serde(default)]
    pub q: String,
    #[serde(default = "default_catalog_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

/// Query parameters for `GET /api/v1/orders`.
#[derive(Debug, Deserialize)]
pub struct ListOrdersQuery {
    #[serde(default)]
    pub patient_id: Option<Uuid>,
    #[serde(default)]
    pub status: Option<OrderStatus>,
    #[serde(default = "default_orders_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

/// Query parameters for `GET /api/v1/orders/:order_id/print-data`.
#[derive(Debug, Deserialize)]
pub struct PrintDataQuery {
    #[serde(default)]
    pub require_approved: bool,
}

/// Combined Axum router for `catalog_router` (`/catalog/*`) and `router` (`/orders/*`)
/// from `pema/api/routers/orders.py` (relative paths mounted under `/api/v1`).
pub fn router() -> Router<CrmHttpState> {
    Router::new()
        // catalog_router
        .route("/catalog/products", get(list_catalog_products_handler))
        .route("/catalog/summary", get(catalog_summary_handler))
        // orders router
        .route("/orders", get(list_orders_handler).post(create_draft_handler))
        .route(
            "/patients/:patient_id/approved-orders",
            get(approved_orders_handler),
        )
        .route(
            "/orders/:order_id",
            get(get_order_handler).put(update_draft_handler),
        )
        .route("/orders/:order_id/approve", post(approve_order_handler))
        .route("/orders/:order_id/print-data", get(print_data_handler))
}

// ===== Catalog handlers =====

async fn list_catalog_products_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppQuery(query): AppQuery<ListCatalogProductsQuery>,
) -> DomainResult<Json<Page<ProductOut>>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let page = catalog::list_catalog_products(&db, &ctx, &query.q, query.limit, query.offset)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(page))
}

async fn catalog_summary_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
) -> DomainResult<Json<CatalogSummaryOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let summary = catalog::catalog_summary(&db, &ctx)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(summary))
}

// ===== Orders handlers =====

async fn list_orders_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppQuery(query): AppQuery<ListOrdersQuery>,
) -> DomainResult<Json<Page<OrderSummaryOut>>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let filter = ListOrdersFilter {
        patient_id: query.patient_id,
        status: query.status,
        limit: query.limit,
        offset: query.offset,
    };
    let page = orders::list_orders(&db, &ctx, &filter)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(page))
}

async fn create_draft_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(body): AppJson<OrderCreate>,
) -> DomainResult<(StatusCode, Json<OrderOut>)> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let created = orders::create_draft(&db, &ctx, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn approved_orders_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
) -> DomainResult<Json<Vec<ApprovedOrderGroupOut>>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let groups = orders::approved_for_patient(&db, &ctx, patient_id)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(groups))
}

async fn get_order_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(order_id): AppPath<Uuid>,
) -> DomainResult<Json<OrderOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let order = orders::get_order(&db, &ctx, order_id)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(order))
}

async fn update_draft_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(order_id): AppPath<Uuid>,
    AppJson(body): AppJson<OrderUpdate>,
) -> DomainResult<Json<OrderOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let updated = orders::update_draft(&db, &ctx, order_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(updated))
}

async fn approve_order_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(order_id): AppPath<Uuid>,
    AppJson(body): AppJson<OrderApprove>,
) -> DomainResult<Json<OrderOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let approved = orders::approve(&db, &ctx, order_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(approved))
}

async fn print_data_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(order_id): AppPath<Uuid>,
    AppQuery(query): AppQuery<PrintDataQuery>,
) -> DomainResult<Json<OrderPrintOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = orders::print_data(&db, &ctx, order_id, query.require_approved)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}
