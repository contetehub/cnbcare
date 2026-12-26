//! Axum HTTP router for `crm-feat-hub-social`, mounted by `crm-server` under `/api/v1`.

use axum::extract::{OriginalUri, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use crm_auth_http::{AppJson, AppQuery, AuthCtx, CrmHttpState};
use crm_contracts::common::JsonObject;
use crm_db_core::{audit, ClinicDb};
use crm_hub_types::{
    PemaHubBookInput, PemaHubBookResult, PemaHubCrmLinkView, PemaHubPushInput, PemaHubPushResult,
    PemaHubState,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{HubSocialError, SocialResult};
use crate::link::{GetCrmLinkQuery, SaveCrmLinkInput};
use crate::{book, connector, link, push, rbac};

const SAFE_PHOTO_MIMES: &[&str] = &["image/jpeg", "image/png", "image/webp", "image/gif"];

#[derive(Debug, Deserialize)]
struct PhotoQueryCheck {
    k: String,
    id: String,
    mid: String,
    index: usize,
    #[serde(rename = "ref")]
    photo_ref: String,
}

/// Mount all six `/hub/*` social channel & CRM bridge endpoints (under `/api/v1`).
pub fn router() -> Router<CrmHttpState> {
    Router::new()
        .route("/hub/state", get(get_state))
        .route("/hub/rpc", post(post_rpc))
        .route("/hub/photo", get(get_photo))
        .route("/hub/crm-link", get(get_crm_link).post(post_crm_link))
        .route("/hub/crm-book", post(post_crm_book))
        .route("/hub/crm-push-photo", post(post_crm_push_photo))
}

async fn get_state(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
) -> SocialResult<Json<PemaHubState>> {
    let request_id = ctx.request_id.clone();
    let run = async {
        rbac::require_inbox_read(&ctx)?;
        let links_count = link::count_visible_links(&state, &ctx).await?;
        let state_out = match connector::get_state(&state.settings).await {
            Ok(resp) => {
                let accounts_count = resp
                    .accounts_count
                    .unwrap_or_else(|| i32::try_from(resp.accounts.len()).unwrap_or(i32::MAX));
                let public_url = if !state.settings.hub_public_url.is_empty() {
                    state.settings.hub_public_url.clone()
                } else {
                    resp.public_url.unwrap_or_default()
                };
                PemaHubState {
                    reachable: resp.reachable.unwrap_or(true),
                    setup: true,
                    unlocked: true,
                    shipping_version: resp.shipping_version.unwrap_or(0),
                    accounts_count,
                    accounts: resp.accounts,
                    configs: resp.configs,
                    links_count,
                    public_url,
                    error: resp.error,
                }
            }
            Err(err) => PemaHubState {
                reachable: false,
                setup: true,
                unlocked: true,
                shipping_version: 0,
                accounts_count: 0,
                accounts: Vec::new(),
                configs: Vec::new(),
                links_count,
                public_url: state.settings.hub_public_url.clone(),
                error: Some(err.message().to_string()),
            },
        };
        Ok::<PemaHubState, HubSocialError>(state_out)
    };
    run.await
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}

async fn post_rpc(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(body): AppJson<Value>,
) -> SocialResult<Response> {
    let request_id = ctx.request_id.clone();
    let run = async {
        let (op, group) = rbac::authorize_rpc(&ctx, &body)?;
        let op_owned = op.to_string();

        let bytes = serde_json::to_vec(&body)
            .map_err(|_| HubSocialError::invalid("Dữ liệu gửi lên không hợp lệ."))?;
        let upstream = connector::post_rpc_raw(&state.settings, bytes).await?;

        if group.is_admin_mutation() {
            let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
            let tx_res = db.begin().await;
            if let Ok(mut tx) = tx_res {
                let mut details = JsonObject::new();
                details.insert("op".to_string(), json!(&op_owned));
                if let Some(k) = body.get("k").and_then(Value::as_str) {
                    details.insert("account_key".to_string(), json!(k));
                }
                if let Some(p) = body.get("p").and_then(Value::as_str) {
                    details.insert("provider".to_string(), json!(p));
                }
                let _ = audit::record(
                    &mut tx,
                    &ctx,
                    "hub_channel.admin_rpc",
                    "hub_channel",
                    Some(&op_owned),
                    Some(details),
                )
                .await;
                let _ = tx.commit().await;
            }
        }

        let is_pdf = upstream
            .content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .eq_ignore_ascii_case("application/pdf");
        let content_type = if is_pdf {
            HeaderValue::from_static("application/pdf")
        } else {
            HeaderValue::from_static("application/json")
        };
        Ok::<Response, HubSocialError>(
            (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, content_type),
                    (
                        header::X_CONTENT_TYPE_OPTIONS,
                        HeaderValue::from_static("nosniff"),
                    ),
                    (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
                ],
                upstream.body,
            )
                .into_response(),
        )
    };
    run.await.map_err(|err| err.with_request_id(request_id))
}

async fn get_photo(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    OriginalUri(uri): OriginalUri,
    AppQuery(params): AppQuery<PhotoQueryCheck>,
) -> SocialResult<Response> {
    let request_id = ctx.request_id.clone();
    let run = async {
        rbac::require_inbox_read(&ctx)?;

        if params.k.trim().is_empty()
            || params.id.trim().is_empty()
            || params.mid.trim().is_empty()
            || params.photo_ref.trim().is_empty()
        {
            return Err(HubSocialError::invalid("Thiếu tham số ảnh."));
        }
        let _ = params.index;

        let raw_query = uri
            .query()
            .filter(|q| !q.is_empty() && !q.bytes().any(|b| b < 0x20 || b == 0x7f))
            .ok_or_else(|| HubSocialError::invalid("Thiếu tham số ảnh."))?;

        let upstream = connector::get_photo_raw(&state.settings, raw_query).await?;
        let base_mime = upstream
            .content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let safe_mime = SAFE_PHOTO_MIMES
            .iter()
            .copied()
            .find(|&allowed| allowed == base_mime)
            .ok_or_else(|| {
                HubSocialError::bad_gateway("Dịch vụ kênh chat không trả về tệp ảnh hợp lệ.")
            })?;

        Ok::<Response, HubSocialError>(
            (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, HeaderValue::from_static(safe_mime)),
                    (
                        header::X_CONTENT_TYPE_OPTIONS,
                        HeaderValue::from_static("nosniff"),
                    ),
                    (
                        header::CACHE_CONTROL,
                        HeaderValue::from_static("private, no-store"),
                    ),
                ],
                upstream.body,
            )
                .into_response(),
        )
    };
    run.await.map_err(|err| err.with_request_id(request_id))
}

async fn get_crm_link(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppQuery(query): AppQuery<GetCrmLinkQuery>,
) -> SocialResult<Json<PemaHubCrmLinkView>> {
    let request_id = ctx.request_id.clone();
    link::get_crm_link(&state, &ctx, query)
        .await
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}

async fn post_crm_link(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(input): AppJson<SaveCrmLinkInput>,
) -> SocialResult<Json<PemaHubCrmLinkView>> {
    let request_id = ctx.request_id.clone();
    link::save_crm_link(&state, &ctx, input)
        .await
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}

async fn post_crm_book(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(input): AppJson<PemaHubBookInput>,
) -> SocialResult<Json<PemaHubBookResult>> {
    let request_id = ctx.request_id.clone();
    book::book_from_chat(&state, &ctx, input)
        .await
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}

async fn post_crm_push_photo(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(input): AppJson<PemaHubPushInput>,
) -> SocialResult<Json<PemaHubPushResult>> {
    let request_id = ctx.request_id.clone();
    push::push_photo(state, ctx, input)
        .await
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}
