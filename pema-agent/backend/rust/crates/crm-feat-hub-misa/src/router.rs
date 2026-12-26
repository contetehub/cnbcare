//! HTTP routes for MISA AMIS Kế toán, mounted by `crm-server` under `/api/v1`.
//!
//! - [`router`]: 5 staff session routes (`/hub/misa/*`), RBAC-protected.
//! - [`internal_router`]: 2 HMAC-signed server-to-server routes (`/hub-internal/misa/*`),
//!   verified via `verify_hub_internal` + `OriginalUri::path_and_query()`.

use axum::body::to_bytes;
use axum::extract::{OriginalUri, Request, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use crm_auth_http::{
    request_id_from_headers, AppJson, AppQuery, AuthCtx, CrmHttpState, MAX_BODY_BYTES,
};
use crm_contracts::errors::DomainError;
use crm_contracts::{require_any, ActionContext, Permission};
use crm_hub_types::{
    verify_hub_internal, HubList, HubMisaConfig, HubMisaConfigInput, HubMisaReconcileReport,
    HubMisaSyncInput, HubMisaVoucher, HUB_INTERNAL_SIG_HEADER, HUB_INTERNAL_TS_HEADER,
};
use serde::Deserialize;

use crate::error::{MisaError, MisaResult};
use crate::store;

/// Permissions allowed to view MISA config, vouchers, and reconciliation reports.
const READ_PERMISSIONS: &[Permission] = &[
    Permission::FinanceRead,
    Permission::AdminAccounts,
    Permission::AdminAgents,
];

/// Permissions allowed to update MISA config or sync vouchers to MISA.
const WRITE_PERMISSIONS: &[Permission] = &[
    Permission::FinanceWrite,
    Permission::AdminAccounts,
    Permission::AdminAgents,
];

#[derive(Debug, Default, Deserialize)]
struct ReconcileQuery {
    #[serde(default)]
    from_date: Option<String>,
    #[serde(default)]
    to_date: Option<String>,
}

/// The five staff routes (authenticated via CRM session cookie), mounted under `/api/v1`.
pub fn router() -> Router<CrmHttpState> {
    Router::new()
        .route("/hub/misa/config", get(get_config).put(put_config))
        .route("/hub/misa/vouchers", get(list_vouchers))
        .route("/hub/misa/vouchers/sync", post(sync_voucher))
        .route("/hub/misa/reconcile", get(reconcile))
}

/// The two internal HMAC-signed routes, mounted under `/api/v1`.
///
/// Kept separate from [`router`] so `crm-server` controls internal exposure explicitly.
pub fn internal_router() -> Router<CrmHttpState> {
    Router::new()
        .route("/hub-internal/misa/vouchers/sync", post(internal_sync))
        .route("/hub-internal/misa/reconcile", get(internal_reconcile))
}

async fn get_config(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
) -> MisaResult<Json<HubMisaConfig>> {
    let request_id = ctx.request_id.clone();
    let run = async {
        require_any(&ctx, READ_PERMISSIONS)?;
        store::get_config(&state).await
    };
    run.await
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}

async fn put_config(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(body): AppJson<HubMisaConfigInput>,
) -> MisaResult<Json<HubMisaConfig>> {
    let request_id = ctx.request_id.clone();
    let run = async {
        require_any(&ctx, WRITE_PERMISSIONS)?;
        store::save_config(&state, &ctx, body).await
    };
    run.await
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}

async fn list_vouchers(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
) -> MisaResult<Json<HubList<HubMisaVoucher>>> {
    let request_id = ctx.request_id.clone();
    let run = async {
        require_any(&ctx, READ_PERMISSIONS)?;
        store::list_vouchers(&state).await
    };
    run.await
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}

async fn sync_voucher(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(body): AppJson<HubMisaSyncInput>,
) -> MisaResult<Json<HubMisaVoucher>> {
    let request_id = ctx.request_id.clone();
    let run = async {
        require_any(&ctx, WRITE_PERMISSIONS)?;
        store::sync_voucher(state, ctx, body).await
    };
    run.await
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}

async fn reconcile(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppQuery(query): AppQuery<ReconcileQuery>,
) -> MisaResult<Json<HubMisaReconcileReport>> {
    let request_id = ctx.request_id.clone();
    let run = async {
        require_any(&ctx, READ_PERMISSIONS)?;
        store::reconcile(&state, query.from_date.as_deref(), query.to_date.as_deref()).await
    };
    run.await
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}

/// Path and query as sent on the wire (`/api/v1/...`), matching what the caller signed.
fn signed_path(uri: &axum::http::Uri) -> &str {
    uri.path_and_query().map_or(uri.path(), |full| full.as_str())
}

/// Verify HMAC-SHA256 signature for `/hub-internal/misa/*`.
///
/// - Missing/empty `hub_internal_key`: HTTP 404 (route hidden while unconfigured).
/// - Missing/invalid/expired timestamp or wrong signature: HTTP 403.
async fn verify_signed_bytes(
    state: &CrmHttpState,
    path: &str,
    req: Request,
) -> MisaResult<Vec<u8>> {
    let key = state
        .settings
        .hub_internal_key
        .as_deref()
        .filter(|k| !k.trim().is_empty())
        .ok_or_else(|| DomainError::not_found("Không tìm thấy."))?;

    let (parts, body) = req.into_parts();
    let bytes = to_bytes(body, MAX_BODY_BYTES)
        .await
        .map_err(|_| DomainError::validation_failed("Dữ liệu gửi lên không hợp lệ."))?;
    let header = |name: &str| parts.headers.get(name).and_then(|v| v.to_str().ok());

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

fn parse_reconcile_query(uri: &axum::http::Uri) -> ReconcileQuery {
    let mut query = ReconcileQuery::default();
    if let Some(raw) = uri.query() {
        for (k, v) in url::form_urlencoded::parse(raw.as_bytes()) {
            match k.as_ref() {
                "from_date" => query.from_date = Some(v.into_owned()),
                "to_date" => query.to_date = Some(v.into_owned()),
                _ => {}
            }
        }
    }
    query
}

async fn internal_sync(
    State(state): State<CrmHttpState>,
    OriginalUri(uri): OriginalUri,
    req: Request,
) -> MisaResult<Json<HubMisaVoucher>> {
    let request_id = request_id_from_headers(req.headers());
    let run = async {
        let bytes = verify_signed_bytes(&state, signed_path(&uri), req).await?;
        let input: HubMisaSyncInput = serde_json::from_slice(&bytes)
            .map_err(|_| MisaError::invalid("Dữ liệu gửi lên không hợp lệ."))?;
        let mut ctx = ActionContext::system(state.clinic_id);
        ctx.request_id = request_id.clone();
        store::sync_voucher(state.clone(), ctx, input).await
    };
    run.await
        .map(Json)
        .map_err(|err| err.with_request_id(request_id.clone()))
}

async fn internal_reconcile(
    State(state): State<CrmHttpState>,
    OriginalUri(uri): OriginalUri,
    req: Request,
) -> MisaResult<Json<HubMisaReconcileReport>> {
    let request_id = request_id_from_headers(req.headers());
    let run = async {
        let _ = verify_signed_bytes(&state, signed_path(&uri), req).await?;
        let query = parse_reconcile_query(&uri);
        store::reconcile(&state, query.from_date.as_deref(), query.to_date.as_deref()).await
    };
    run.await
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}
