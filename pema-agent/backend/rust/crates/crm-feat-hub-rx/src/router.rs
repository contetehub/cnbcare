//! HTTP routes, mounted by `crm-server` under `/api/v1`.

use axum::body::to_bytes;
use axum::extract::{OriginalUri, Request, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use crm_auth_http::{
    request_id_from_headers, AppJson, AppQuery, AuthCtx, CrmHttpState, CurrentUser, MAX_BODY_BYTES,
};
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::{require, ActionContext, Permission};
use crm_hub_types::{
    verify_hub_internal, HubList, HubRxDiagnosis, HubRxPayload, HubRxRecord, HubRxValidationResult,
    HUB_INTERNAL_SIG_HEADER, HUB_INTERNAL_TS_HEADER,
};
use serde::Deserialize;
use serde_json::Value;

use crate::{reference, store, validate};

/// Reading, looking up and checking a prescription.
const READ_PERMISSION: Permission = Permission::PatientRead;
/// Sending one: clinical writing, held by Owner and Doctor only. Reception does not have it.
const SUBMIT_PERMISSION: Permission = Permission::SessionWrite;

#[derive(Debug, Deserialize)]
struct DiagnosesQuery {
    #[serde(default)]
    q: String,
}

/// The five staff routes (session cookie).
pub fn router() -> Router<CrmHttpState> {
    Router::new()
        .route("/hub/prescriptions", get(list))
        .route("/hub/prescriptions/diagnoses", get(diagnoses))
        .route("/hub/prescriptions/sample", get(sample))
        .route("/hub/prescriptions/validate", post(validate_rx))
        .route("/hub/prescriptions/submit", post(submit))
}

/// The two internal routes, signed with the hub's internal key instead of a session.
///
/// NOT merged into [`router`]: mount it only when the system owner has approved it in writing (L5).
/// The agent also holds that key, a new way into the CRM is the owner's decision, and a doctor must
/// approve a prescription before it is sent.
pub fn internal_router() -> Router<CrmHttpState> {
    Router::new()
        .route("/hub-internal/prescriptions/validate", post(internal_validate))
        .route("/hub-internal/prescriptions/submit", post(internal_submit))
}

fn validation_result(value: &Value) -> HubRxValidationResult {
    let errors = validate::check(value).err().unwrap_or_default();
    HubRxValidationResult {
        valid: errors.is_empty(),
        errors,
    }
}

async fn list(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
) -> DomainResult<Json<HubList<HubRxRecord>>> {
    let run = async {
        require(&ctx, READ_PERMISSION)?;
        store::list(&state, &ctx).await
    };
    run.await
        .map(Json)
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))
}

async fn diagnoses(
    AuthCtx(ctx): AuthCtx,
    AppQuery(query): AppQuery<DiagnosesQuery>,
) -> DomainResult<Json<HubList<HubRxDiagnosis>>> {
    require(&ctx, READ_PERMISSION).map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    let items = reference::find_diagnoses(&query.q);
    let total = items.len() as i64;
    Ok(Json(HubList { items, total }))
}

async fn sample(AuthCtx(ctx): AuthCtx) -> DomainResult<Json<HubRxPayload>> {
    require(&ctx, READ_PERMISSION)
        .and_then(|_| reference::sample())
        .map(Json)
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))
}

async fn validate_rx(
    AuthCtx(ctx): AuthCtx,
    AppJson(body): AppJson<Value>,
) -> DomainResult<Json<HubRxValidationResult>> {
    require(&ctx, READ_PERMISSION).map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(validation_result(&body)))
}

async fn submit(
    State(state): State<CrmHttpState>,
    CurrentUser(user): CurrentUser,
    AuthCtx(ctx): AuthCtx,
    AppJson(body): AppJson<Value>,
) -> DomainResult<Json<HubRxRecord>> {
    let request_id = ctx.request_id.clone();
    let run = async {
        require(&ctx, SUBMIT_PERMISSION)?;
        store::submit(state, ctx, Some(user.display_name), body).await
    };
    run.await
        .map(Json)
        .map_err(|err| err.with_request_id(request_id))
}

/// Check the key and the signature, and only then read the body as JSON.
///
/// No key configured: 404, as if the route did not exist. Wrong or old signature: 403.
async fn signed_json(state: &CrmHttpState, path: &str, req: Request) -> DomainResult<Value> {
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
        return Err(DomainError::forbidden("Chữ ký không hợp lệ."));
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| DomainError::validation_failed("Dữ liệu gửi lên không hợp lệ."))
}

/// Path and query as sent on the wire (`/api/v1/...`), which is what the caller signed.
fn signed_path(uri: &axum::http::Uri) -> &str {
    uri.path_and_query().map_or(uri.path(), |full| full.as_str())
}

async fn internal_validate(
    State(state): State<CrmHttpState>,
    OriginalUri(uri): OriginalUri,
    req: Request,
) -> DomainResult<Json<HubRxValidationResult>> {
    let request_id = request_id_from_headers(req.headers());
    signed_json(&state, signed_path(&uri), req)
        .await
        .map(|body| Json(validation_result(&body)))
        .map_err(|err| err.with_request_id(request_id))
}

async fn internal_submit(
    State(state): State<CrmHttpState>,
    OriginalUri(uri): OriginalUri,
    req: Request,
) -> DomainResult<Json<HubRxRecord>> {
    let request_id = request_id_from_headers(req.headers());
    let run = async {
        let body = signed_json(&state, signed_path(&uri), req).await?;
        let mut ctx = ActionContext::system(state.clinic_id);
        ctx.request_id = request_id.clone();
        store::submit(state.clone(), ctx, None, body).await
    };
    run.await
        .map(Json)
        .map_err(|err| err.with_request_id(request_id.clone()))
}
