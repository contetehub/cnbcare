//! Staff HTTP routes for `/hub/ghtk/*`, mounted under `/api/v1`.

use axum::extract::State;
use axum::http::{header, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use crm_auth_http::{AppJson, AppPath, AuthCtx, CrmHttpState};
use crm_contracts::{has_permission, require, require_any, Permission};
use crm_hub_types::{
    HubGhtkConfig, HubGhtkConfigInput, HubGhtkCreateShipmentInput, HubGhtkEstimateInput,
    HubGhtkEstimateResult, HubGhtkShipment, HubGhtkWebhookEvent, HubList,
};

use crate::error::HubResult;
use crate::service;

/// Fee quotes, shipment listing and tracking: open to reception and clinical/finance staff.
const READ_PERMISSIONS: &[Permission] = &[
    Permission::AppointmentRead,
    Permission::PatientRead,
    Permission::OrderRead,
    Permission::OrderWrite,
    Permission::FinanceRead,
];

/// Configuring GHTK credentials and seeing `webhook_url` (which carries a secret).
const CONFIG_PERMISSIONS: &[Permission] = &[
    Permission::AdminAccounts,
    Permission::AdminAgents,
    Permission::FinanceWrite,
];

/// Creating/cancelling shipments and printing shipping labels.
const WRITE_SHIPMENT_PERMISSION: Permission = Permission::OrderWrite;

/// The 9 staff routes under `/hub/ghtk/*`.
pub fn router() -> Router<CrmHttpState> {
    Router::new()
        .route("/hub/ghtk/config", get(get_config).put(save_config))
        .route("/hub/ghtk/estimate-fee", post(estimate_fee))
        .route(
            "/hub/ghtk/shipments",
            get(list_shipments).post(create_shipment),
        )
        .route("/hub/ghtk/shipments/:tracking_code", get(track_shipment))
        .route(
            "/hub/ghtk/shipments/:tracking_code/cancel",
            post(cancel_shipment),
        )
        .route("/hub/ghtk/shipments/:tracking_code/label", get(label_pdf))
        .route("/hub/ghtk/webhooks", get(list_webhooks))
}

fn can_configure(ctx: &crm_contracts::ActionContext) -> bool {
    CONFIG_PERMISSIONS
        .iter()
        .any(|&permission| has_permission(ctx, permission))
}

fn no_store_json<T: serde::Serialize>(value: T) -> Response {
    (
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(value),
    )
        .into_response()
}

async fn get_config(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
) -> HubResult<Response> {
    let request_id = ctx.request_id.clone();
    let result: HubResult<Response> = async {
        let configurable = can_configure(&ctx);
        if !configurable {
            require_any(&ctx, READ_PERMISSIONS)?;
        }
        let cfg: HubGhtkConfig = service::get_config(&state, configurable).await?;
        Ok(no_store_json(cfg))
    }
    .await;
    result.map_err(|err| err.with_request_id(request_id))
}

async fn save_config(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(input): AppJson<HubGhtkConfigInput>,
) -> HubResult<Response> {
    let request_id = ctx.request_id.clone();
    let result: HubResult<Response> = async {
        require_any(&ctx, CONFIG_PERMISSIONS)?;
        let cfg: HubGhtkConfig = service::save_config(&state, &ctx, input).await?;
        Ok(no_store_json(cfg))
    }
    .await;
    result.map_err(|err| err.with_request_id(request_id))
}

async fn estimate_fee(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(input): AppJson<HubGhtkEstimateInput>,
) -> HubResult<Json<HubGhtkEstimateResult>> {
    let request_id = ctx.request_id.clone();
    let result: HubResult<HubGhtkEstimateResult> = async {
        require_any(&ctx, READ_PERMISSIONS)?;
        service::estimate_fee(&state, input).await
    }
    .await;
    result
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}

async fn list_shipments(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
) -> HubResult<Json<HubList<HubGhtkShipment>>> {
    let request_id = ctx.request_id.clone();
    let result: HubResult<HubList<HubGhtkShipment>> = async {
        require_any(&ctx, READ_PERMISSIONS)?;
        service::list_shipments(&state).await
    }
    .await;
    result
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}

async fn create_shipment(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(input): AppJson<HubGhtkCreateShipmentInput>,
) -> HubResult<Json<HubGhtkShipment>> {
    let request_id = ctx.request_id.clone();
    let result: HubResult<HubGhtkShipment> = async {
        require(&ctx, WRITE_SHIPMENT_PERMISSION)?;
        service::create_shipment(state, ctx, input).await
    }
    .await;
    result
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}

async fn track_shipment(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(tracking_code): AppPath<String>,
) -> HubResult<Json<HubGhtkShipment>> {
    let request_id = ctx.request_id.clone();
    let result: HubResult<HubGhtkShipment> = async {
        require_any(&ctx, READ_PERMISSIONS)?;
        service::track_shipment(&state, &tracking_code).await
    }
    .await;
    result
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}

async fn cancel_shipment(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(tracking_code): AppPath<String>,
) -> HubResult<Json<HubGhtkShipment>> {
    let request_id = ctx.request_id.clone();
    let result: HubResult<HubGhtkShipment> = async {
        require(&ctx, WRITE_SHIPMENT_PERMISSION)?;
        service::cancel_shipment(state, ctx, &tracking_code).await
    }
    .await;
    result
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}

async fn label_pdf(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(tracking_code): AppPath<String>,
) -> HubResult<Response> {
    let request_id = ctx.request_id.clone();
    let result: HubResult<Response> = async {
        require(&ctx, WRITE_SHIPMENT_PERMISSION)?;
        let (bytes, code) = service::label_pdf(&state, &tracking_code).await?;
        let safe_name: String = code
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            .take(80)
            .collect();
        let disposition = format!("inline; filename=\"ghtk-{safe_name}.pdf\"");
        let disposition_val = HeaderValue::from_str(&disposition)
            .unwrap_or_else(|_| HeaderValue::from_static("inline; filename=\"ghtk-label.pdf\""));

        Ok((
            [
                (header::CONTENT_TYPE, HeaderValue::from_static("application/pdf")),
                (header::CONTENT_DISPOSITION, disposition_val),
                (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
                (
                    header::X_CONTENT_TYPE_OPTIONS,
                    HeaderValue::from_static("nosniff"),
                ),
            ],
            bytes,
        )
            .into_response())
    }
    .await;
    result.map_err(|err| err.with_request_id(request_id))
}

async fn list_webhooks(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
) -> HubResult<Json<HubList<HubGhtkWebhookEvent>>> {
    let request_id = ctx.request_id.clone();
    let result: HubResult<HubList<HubGhtkWebhookEvent>> = async {
        if !can_configure(&ctx) {
            require_any(&ctx, READ_PERMISSIONS)?;
        }
        service::list_webhooks(&state).await
    }
    .await;
    result
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}
