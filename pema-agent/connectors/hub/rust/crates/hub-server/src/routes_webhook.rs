use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::routing::post;
use axum::{Json, Router};
use hub_proto::HubError;
use serde_json::Value;

use crate::error::InternalApiError;
use crate::state::AppState;

pub fn webhook_router(state: AppState) -> Router {
    Router::new()
        .route("/webhooks/pancake/:secret", post(handle_pancake_webhook))
        .route("/webhooks/tiktok/:secret", post(handle_tiktok_webhook))
        .with_state(state)
}

async fn handle_pancake_webhook(
    State(state): State<AppState>,
    Path(secret): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, InternalApiError> {
    let header_pairs = collect_headers(&headers);
    let resp = state
        .pancake
        .handle_webhook(&secret, &header_pairs, &body)
        .await?;
    let val = serde_json::to_value(resp).map_err(|_| HubError::internal())?;
    Ok(Json(val))
}

async fn handle_tiktok_webhook(
    State(state): State<AppState>,
    Path(secret): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, InternalApiError> {
    let header_pairs = collect_headers(&headers);
    let resp = state
        .tiktok
        .handle_webhook(&secret, &header_pairs, &body)
        .await?;
    let val = serde_json::to_value(resp).map_err(|_| HubError::internal())?;
    Ok(Json(val))
}

fn collect_headers(headers: &HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .filter_map(|(k, v)| {
            v.to_str()
                .ok()
                .map(|val| (k.as_str().to_string(), val.to_string()))
        })
        .collect()
}
