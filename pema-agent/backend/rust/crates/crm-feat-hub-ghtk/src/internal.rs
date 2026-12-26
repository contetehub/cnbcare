//! Internal HMAC-signed routes `/hub-internal/ghtk/*`, mounted under `/api/v1`.
//!
//! - [`read_router`]: read-only fee estimation and shipment tracking (merged into crate `router()`).
//! - [`internal_write_router`]: creating and cancelling real shipments (mounted separately under L5).

use axum::body::to_bytes;
use axum::extract::{OriginalUri, Request, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use crm_auth_http::{request_id_from_headers, AppPath, CrmHttpState, MAX_BODY_BYTES};
use crm_contracts::errors::DomainError;
use crm_contracts::ActionContext;
use crm_hub_types::{
    verify_hub_internal, HubGhtkCreateShipmentInput, HubGhtkEstimateInput, HubGhtkEstimateResult,
    HubGhtkShipment, HUB_INTERNAL_SIG_HEADER, HUB_INTERNAL_TS_HEADER,
};
use serde::de::DeserializeOwned;

use crate::error::HubResult;
use crate::service;

/// The 2 read-only internal routes, signed with `PEMA_HUB_INTERNAL_KEY`.
pub fn read_router() -> Router<CrmHttpState> {
    Router::new()
        .route("/hub-internal/ghtk/estimate-fee", post(internal_estimate_fee))
        .route(
            "/hub-internal/ghtk/shipments/:tracking_code",
            get(internal_track_shipment),
        )
}

/// The 2 write internal routes, signed with `PEMA_HUB_INTERNAL_KEY`.
///
/// Kept separate from [`crate::router`] so `crm-server` mounts them only when explicitly approved (L5).
pub fn internal_write_router() -> Router<CrmHttpState> {
    Router::new()
        .route("/hub-internal/ghtk/shipments", post(internal_create_shipment))
        .route(
            "/hub-internal/ghtk/shipments/:tracking_code/cancel",
            post(internal_cancel_shipment),
        )
}

/// Path and query exactly as sent on the wire (`/api/v1/...`), matching what `HubClient` signs.
fn signed_path(uri: &axum::http::Uri) -> &str {
    uri.path_and_query().map_or(uri.path(), |full| full.as_str())
}

/// Verify `PEMA_HUB_INTERNAL_KEY` presence (404 if unset) and HMAC-SHA256 signature (403 if invalid).
async fn verify_signed_bytes(
    state: &CrmHttpState,
    path: &str,
    req: Request,
) -> HubResult<Vec<u8>> {
    let key = state
        .settings
        .hub_internal_key
        .as_deref()
        .filter(|key| !key.trim().is_empty())
        .ok_or_else(|| DomainError::not_found("Không tìm thấy."))?;

    let (parts, body) = req.into_parts();
    let bytes = to_bytes(body, MAX_BODY_BYTES)
        .await
        .map_err(|_| DomainError::validation_failed("Dữ liệu gửi lên không hợp lệ."))?;

    let header = |name: &str| parts.headers.get(name).and_then(|value| value.to_str().ok());
    if !verify_hub_internal(
        key,
        header(HUB_INTERNAL_TS_HEADER),
        header(HUB_INTERNAL_SIG_HEADER),
        parts.method.as_str(),
        path,
        &bytes,
        Utc::now().timestamp(),
    ) {
        return Err(DomainError::forbidden("Chữ ký không hợp lệ.").into());
    }
    Ok(bytes.to_vec())
}

async fn signed_json<T: DeserializeOwned>(
    state: &CrmHttpState,
    path: &str,
    req: Request,
) -> HubResult<T> {
    let bytes = verify_signed_bytes(state, path, req).await?;
    serde_json::from_slice(&bytes)
        .map_err(|_| DomainError::validation_failed("Dữ liệu gửi lên không hợp lệ.").into())
}

async fn internal_estimate_fee(
    State(state): State<CrmHttpState>,
    OriginalUri(uri): OriginalUri,
    req: Request,
) -> HubResult<Json<HubGhtkEstimateResult>> {
    let request_id = request_id_from_headers(req.headers());
    let result: HubResult<HubGhtkEstimateResult> = async {
        let input: HubGhtkEstimateInput = signed_json(&state, signed_path(&uri), req).await?;
        service::estimate_fee(&state, input).await
    }
    .await;
    result
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}

async fn internal_track_shipment(
    State(state): State<CrmHttpState>,
    OriginalUri(uri): OriginalUri,
    AppPath(tracking_code): AppPath<String>,
    req: Request,
) -> HubResult<Json<HubGhtkShipment>> {
    let request_id = request_id_from_headers(req.headers());
    let result: HubResult<HubGhtkShipment> = async {
        let _ = verify_signed_bytes(&state, signed_path(&uri), req).await?;
        service::track_shipment(&state, &tracking_code).await
    }
    .await;
    result
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}

async fn internal_create_shipment(
    State(state): State<CrmHttpState>,
    OriginalUri(uri): OriginalUri,
    req: Request,
) -> HubResult<Json<HubGhtkShipment>> {
    let request_id = request_id_from_headers(req.headers());
    let result: HubResult<HubGhtkShipment> = async {
        let input: HubGhtkCreateShipmentInput = signed_json(&state, signed_path(&uri), req).await?;
        let mut ctx = ActionContext::system(state.clinic_id);
        ctx.request_id = request_id.clone();
        service::create_shipment(state.clone(), ctx, input).await
    }
    .await;
    result
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}

async fn internal_cancel_shipment(
    State(state): State<CrmHttpState>,
    OriginalUri(uri): OriginalUri,
    AppPath(tracking_code): AppPath<String>,
    req: Request,
) -> HubResult<Json<HubGhtkShipment>> {
    let request_id = request_id_from_headers(req.headers());
    let result: HubResult<HubGhtkShipment> = async {
        let _ = verify_signed_bytes(&state, signed_path(&uri), req).await?;
        let mut ctx = ActionContext::system(state.clinic_id);
        ctx.request_id = request_id.clone();
        service::cancel_shipment(state.clone(), ctx, &tracking_code).await
    }
    .await;
    result
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}
