//! Axum router for Patient 360 care tabs: plans, sessions, consult notes, and clinical media
//! (mounted under `/api/v1`).
//!
//! Matches 100% of HTTP methods, paths, query/body schemas, status codes, headers, and DTOs in
//! `pema/api/routers/patient_care.py` and `openapi.json`.

use axum::body::{to_bytes, Body};
use axum::extract::State;
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use crm_auth_http::extractors::VALIDATION_FAILED_MESSAGE;
use crm_auth_http::{AppJson, AppPath, AppQuery, AuthCtx, CrmHttpState};
use crm_contracts::errors::{DomainError, DomainResult, ErrorCode};
use crm_contracts::patient_care::{
    ConsultNoteApprove, ConsultNoteDraftCreate, ConsultNoteOut, MediaOut, MediaUploadIntent,
    MediaUploadTarget, PlanCreate, PlanUpdate, SessionComplete, SessionCreate, SessionDetailOut,
    SessionReview, MEDIA_MAX_BYTES,
};
use crm_contracts::patients::TreatmentPlanOut;
use crm_db_core::ClinicDb;
use serde::Deserialize;
use uuid::Uuid;

use crate::actions::{consult_notes, media, plans, sessions};

const MEDIA_BODY_TOO_LARGE_MESSAGE: &str = "Ảnh vượt quá dung lượng cho phép.";

/// Query parameters for `PUT /api/v1/media/:media_id/content`.
#[derive(Debug, Deserialize)]
pub struct UploadMediaContentQuery {
    pub exp: i64,
    pub sig: String,
}

/// Query parameters for `GET /api/v1/patients/:patient_id/media`.
#[derive(Debug, Deserialize)]
pub struct ListMediaQuery {
    #[serde(default)]
    pub session_id: Option<Uuid>,
}

/// Combined Axum router for `crm-feat-care` (mounted under `/api/v1`).
pub fn router() -> Router<CrmHttpState> {
    Router::new()
        // plans
        .route(
            "/patients/:patient_id/plans",
            get(list_plans_handler).post(create_plan_handler),
        )
        .route("/plans/:plan_id", patch(update_plan_handler))
        // sessions
        .route(
            "/patients/:patient_id/sessions",
            get(list_sessions_handler).post(create_session_handler),
        )
        .route("/sessions/:session_id/complete", post(complete_session_handler))
        .route("/sessions/:session_id/review", post(review_session_handler))
        // consult notes
        .route(
            "/patients/:patient_id/consult-notes",
            get(list_consult_notes_handler).post(create_consult_draft_handler),
        )
        .route(
            "/consult-notes/:note_id/approve",
            post(approve_consult_note_handler),
        )
        // clinical media
        .route(
            "/patients/:patient_id/media/upload-intent",
            post(media_upload_intent_handler),
        )
        .route(
            "/media/:media_id/content",
            put(upload_media_content_handler).get(media_content_handler),
        )
        .route("/media/:media_id/confirm", post(confirm_media_handler))
        .route("/patients/:patient_id/media", get(list_media_handler))
}

fn signing_secret(state: &CrmHttpState) -> DomainResult<&[u8]> {
    state.jwt_secret().map(str::as_bytes)
}

async fn read_capped_body(
    headers: &HeaderMap,
    body: Body,
    limit: usize,
) -> DomainResult<bytes::Bytes> {
    if let Some(raw_len) = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
    {
        if let Ok(len) = raw_len.trim().parse::<usize>() {
            if len > limit {
                return Err(DomainError::new(
                    ErrorCode::PayloadTooLarge,
                    MEDIA_BODY_TOO_LARGE_MESSAGE,
                ));
            }
        }
    }

    to_bytes(body, limit).await.map_err(|err| {
        let msg = err.to_string();
        if msg.contains("length limit exceeded") {
            DomainError::new(ErrorCode::PayloadTooLarge, MEDIA_BODY_TOO_LARGE_MESSAGE)
        } else {
            DomainError::validation_failed(VALIDATION_FAILED_MESSAGE)
        }
    })
}

// ===== Plans handlers =====

async fn list_plans_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
) -> DomainResult<Json<Vec<TreatmentPlanOut>>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let items = plans::list_plans(&db, &ctx, patient_id)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(items))
}

async fn create_plan_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
    AppJson(body): AppJson<PlanCreate>,
) -> DomainResult<(StatusCode, Json<TreatmentPlanOut>)> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let created = plans::create_plan(&db, &ctx, patient_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn update_plan_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(plan_id): AppPath<Uuid>,
    AppJson(body): AppJson<PlanUpdate>,
) -> DomainResult<Json<TreatmentPlanOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let updated = plans::update_plan(&db, &ctx, plan_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(updated))
}

// ===== Sessions handlers =====

async fn list_sessions_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
) -> DomainResult<Json<Vec<SessionDetailOut>>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let items = sessions::list_sessions(&db, &ctx, patient_id)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(items))
}

async fn create_session_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
    AppJson(body): AppJson<SessionCreate>,
) -> DomainResult<(StatusCode, Json<SessionDetailOut>)> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let created =
        sessions::create_session(&db, &ctx, patient_id, body, Some(&state.live.publisher))
            .await
            .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn complete_session_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(session_id): AppPath<Uuid>,
    AppJson(body): AppJson<SessionComplete>,
) -> DomainResult<Json<SessionDetailOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let finished =
        sessions::complete_session(&db, &ctx, session_id, body, Some(&state.live.publisher))
            .await
            .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(finished))
}

async fn review_session_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(session_id): AppPath<Uuid>,
    AppJson(body): AppJson<SessionReview>,
) -> DomainResult<Json<SessionDetailOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let reviewed = sessions::review_session(&db, &ctx, session_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(reviewed))
}

// ===== Consult notes handlers =====

async fn list_consult_notes_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
) -> DomainResult<Json<Vec<ConsultNoteOut>>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let items = consult_notes::list_notes(&db, &ctx, patient_id)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(items))
}

async fn create_consult_draft_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
    AppJson(body): AppJson<ConsultNoteDraftCreate>,
) -> DomainResult<(StatusCode, Json<ConsultNoteOut>)> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let created = consult_notes::create_draft(&db, &ctx, patient_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn approve_consult_note_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(note_id): AppPath<Uuid>,
    AppJson(body): AppJson<ConsultNoteApprove>,
) -> DomainResult<Json<ConsultNoteOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let approved = consult_notes::approve_note(&db, &ctx, note_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(approved))
}

// ===== Clinical media handlers =====

async fn media_upload_intent_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
    AppJson(body): AppJson<MediaUploadIntent>,
) -> DomainResult<(StatusCode, Json<MediaUploadTarget>)> {
    let secret = signing_secret(&state).map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let target = media::upload_intent(&db, &ctx, patient_id, body, secret)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok((StatusCode::CREATED, Json(target)))
}

async fn upload_media_content_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(media_id): AppPath<Uuid>,
    AppQuery(query): AppQuery<UploadMediaContentQuery>,
    headers: HeaderMap,
    body: Body,
) -> DomainResult<Json<MediaOut>> {
    if query.sig.chars().count() > 128 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE)
            .with_request_id(ctx.request_id.clone()));
    }
    let secret = signing_secret(&state).map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    let data = read_capped_body(&headers, body, MEDIA_MAX_BYTES)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let stored = media::store_content(
        &db,
        state.media_storage.as_ref(),
        &ctx,
        media_id,
        query.exp,
        &query.sig,
        &data,
        secret,
    )
    .await
    .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(stored))
}

async fn confirm_media_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(media_id): AppPath<Uuid>,
) -> DomainResult<Json<MediaOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let confirmed = media::confirm_upload(
        &db,
        state.media_storage.as_ref(),
        &ctx,
        media_id,
        Some(&state.live.publisher),
    )
    .await
    .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(confirmed))
}

async fn list_media_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
    AppQuery(query): AppQuery<ListMediaQuery>,
) -> DomainResult<Json<Vec<MediaOut>>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let items = media::list_media(&db, &ctx, patient_id, query.session_id)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(items))
}

async fn media_content_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(media_id): AppPath<Uuid>,
) -> DomainResult<Response> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let (data, mime) = media::read_content(&db, state.media_storage.as_ref(), &ctx, media_id)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    let content_type = HeaderValue::from_str(&mime)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    Ok((
        [
            (header::CONTENT_TYPE, content_type),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-store"),
            ),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
            (
                header::CONTENT_DISPOSITION,
                HeaderValue::from_static("inline"),
            ),
        ],
        data,
    )
        .into_response())
}
