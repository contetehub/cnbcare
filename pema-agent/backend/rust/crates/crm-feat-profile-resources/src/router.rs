//! Axum router for patient profile dialogs, patient app notes/brief, service plans, finance tab,
//! service catalog, follow-up protocols, clinic resources (doctors/rooms/blocks), and photo studio.
//!
//! Mounted under `/api/v1`. Matches 100% of HTTP methods, paths, query/path/body schemas, status
//! codes (`200`/`201`/`204`), and DTOs in `pema/api/routers/{patient_profile,services,resources}.py`
//! and `openapi.json`.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use chrono::NaiveDate;
use crm_auth_http::extractors::VALIDATION_FAILED_MESSAGE;
use crm_auth_http::{AppJson, AppPath, AppQuery, AuthCtx, CrmHttpState};
use crm_contracts::catalog::{
    ProtocolCreate, ProtocolOut, ProtocolUpdate, ResourcesOut, RoomBlockCreate, RoomBlockOut,
    RoomCreate, RoomOut, RoomUpdate, ServiceCreate, ServiceDetailOut, ServiceOut, ServiceUpdate,
    StudioOut,
};
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::patient_profile::{
    AlertsOut, AlertsUpdate, AppUpdateCreate, AppUpdateKind, AppUpdateOut, BriefApprove,
    BriefApprovedOut, BriefDraftOut, ClinicalNoteOut, ClinicalNoteUpdate, ExpectedReturnOut,
    ExpectedReturnUpdate, PatientFinanceTabOut, ServicePlanCreate, MAX_ALERTS,
};
use crm_contracts::patients::TreatmentPlanOut;
use crm_db_core::ClinicDb;
use serde::Deserialize;
use uuid::Uuid;

use crate::actions::{patient_app, patient_profile, protocols, resources, services, studio};

/// Query parameters for `GET /api/v1/patients/:patient_id/app-updates`.
#[derive(Debug, Deserialize)]
pub struct ListAppUpdatesQuery {
    #[serde(default)]
    pub kind: Option<AppUpdateKind>,
}

/// Query parameters for `GET /api/v1/services`.
#[derive(Debug, Deserialize)]
pub struct ListServicesQuery {
    #[serde(default)]
    pub active: Option<bool>,
}

/// Query parameters for `GET /api/v1/resources`.
#[derive(Debug, Deserialize)]
pub struct GetResourcesQuery {
    #[serde(default)]
    pub day: Option<NaiveDate>,
}

/// Query parameters for `GET /api/v1/studio/:patient_id`.
#[derive(Debug, Deserialize)]
pub struct GetStudioQuery {
    #[serde(default)]
    pub view: Option<String>,
}

/// Combined Axum router for `crm-feat-profile-resources` (mounted under `/api/v1`).
pub fn router() -> Router<CrmHttpState> {
    Router::new()
        // routers/patient_profile.py
        .route("/patients/:patient_id/alerts", put(save_alerts_handler))
        .route(
            "/patients/:patient_id/clinical-note",
            get(get_clinical_note_handler).put(save_clinical_note_handler),
        )
        .route(
            "/patients/:patient_id/expected-return",
            put(save_expected_return_handler),
        )
        .route(
            "/patients/:patient_id/app-updates",
            get(list_app_updates_handler).post(send_app_update_handler),
        )
        .route("/patients/:patient_id/brief", get(get_brief_handler))
        .route(
            "/patients/:patient_id/brief/approve",
            post(approve_brief_handler),
        )
        .route(
            "/patients/:patient_id/service-plans",
            post(add_service_plan_handler),
        )
        .route(
            "/patients/:patient_id/finance-tab",
            get(get_finance_tab_handler),
        )
        // routers/services.py (router + protocols_router)
        .route(
            "/services",
            get(list_services_handler).post(create_service_handler),
        )
        .route(
            "/services/:service_id",
            get(get_service_handler).patch(update_service_handler),
        )
        .route(
            "/protocols",
            get(list_protocols_handler).post(create_protocol_handler),
        )
        .route("/protocols/:protocol_id", patch(update_protocol_handler))
        // routers/resources.py (router + studio_router)
        .route("/resources", get(get_resources_handler))
        .route("/rooms", post(create_room_handler))
        .route("/rooms/:room_id", patch(update_room_handler))
        .route("/room-blocks", post(create_room_block_handler))
        .route("/room-blocks/:block_id", delete(delete_room_block_handler))
        .route("/studio/:patient_id", get(get_studio_handler))
}

// ===== Patient profile handlers =====

async fn save_alerts_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
    AppJson(body): AppJson<AlertsUpdate>,
) -> DomainResult<Json<AlertsOut>> {
    if body.alerts.len() > MAX_ALERTS {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE)
            .with_request_id(ctx.request_id.clone()));
    }
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = patient_profile::save_alerts(&db, &ctx, patient_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn get_clinical_note_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
) -> DomainResult<Json<ClinicalNoteOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = patient_profile::get_clinical_note(&db, &ctx, patient_id)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn save_clinical_note_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
    AppJson(body): AppJson<ClinicalNoteUpdate>,
) -> DomainResult<Json<ClinicalNoteOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = patient_profile::save_clinical_note(&db, &ctx, patient_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn save_expected_return_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
    AppJson(body): AppJson<ExpectedReturnUpdate>,
) -> DomainResult<Json<ExpectedReturnOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = patient_profile::save_expected_return(&db, &ctx, patient_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn list_app_updates_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
    AppQuery(query): AppQuery<ListAppUpdatesQuery>,
) -> DomainResult<Json<Vec<AppUpdateOut>>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let items = patient_app::list_updates(&db, &ctx, patient_id, query.kind)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(items))
}

async fn send_app_update_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
    AppJson(body): AppJson<AppUpdateCreate>,
) -> DomainResult<(StatusCode, Json<AppUpdateOut>)> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let created = patient_app::send_update(&db, &ctx, patient_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn get_brief_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
) -> DomainResult<Json<BriefDraftOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = patient_app::get_brief(&db, &ctx, patient_id)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn approve_brief_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
    AppJson(body): AppJson<BriefApprove>,
) -> DomainResult<(StatusCode, Json<BriefApprovedOut>)> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let created = patient_app::approve_brief(&db, &ctx, patient_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn add_service_plan_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
    AppJson(body): AppJson<ServicePlanCreate>,
) -> DomainResult<(StatusCode, Json<TreatmentPlanOut>)> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let created = patient_profile::add_service_plan(&db, &ctx, patient_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn get_finance_tab_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
) -> DomainResult<Json<PatientFinanceTabOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = patient_profile::finance_tab(&db, &ctx, patient_id)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

// ===== Services & protocols handlers =====

async fn list_services_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppQuery(query): AppQuery<ListServicesQuery>,
) -> DomainResult<Json<Vec<ServiceOut>>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let items = services::list_services(&db, &ctx, query.active)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(items))
}

async fn create_service_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(body): AppJson<ServiceCreate>,
) -> DomainResult<(StatusCode, Json<ServiceOut>)> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let created = services::create_service(&db, &ctx, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn get_service_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(service_id): AppPath<Uuid>,
) -> DomainResult<Json<ServiceDetailOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let detail = services::get_service(&db, &ctx, service_id)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(detail))
}

async fn update_service_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(service_id): AppPath<Uuid>,
    AppJson(body): AppJson<ServiceUpdate>,
) -> DomainResult<Json<ServiceOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let updated = services::update_service(&db, &ctx, service_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(updated))
}

async fn list_protocols_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
) -> DomainResult<Json<Vec<ProtocolOut>>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let items = protocols::list_protocols(&db, &ctx)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(items))
}

async fn create_protocol_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(body): AppJson<ProtocolCreate>,
) -> DomainResult<(StatusCode, Json<ProtocolOut>)> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let created = protocols::create_protocol(&db, &ctx, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn update_protocol_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(protocol_id): AppPath<Uuid>,
    AppJson(body): AppJson<ProtocolUpdate>,
) -> DomainResult<Json<ProtocolOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let updated = protocols::update_protocol(&db, &ctx, protocol_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(updated))
}

// ===== Resources & studio handlers =====

async fn get_resources_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppQuery(query): AppQuery<GetResourcesQuery>,
) -> DomainResult<Json<ResourcesOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = resources::list_resources(&db, &ctx, query.day)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn create_room_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(body): AppJson<RoomCreate>,
) -> DomainResult<(StatusCode, Json<RoomOut>)> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let created = resources::create_room(&db, &ctx, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn update_room_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(room_id): AppPath<Uuid>,
    AppJson(body): AppJson<RoomUpdate>,
) -> DomainResult<Json<RoomOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let updated = resources::update_room(&db, &ctx, room_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(updated))
}

async fn create_room_block_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(body): AppJson<RoomBlockCreate>,
) -> DomainResult<(StatusCode, Json<RoomBlockOut>)> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let created = resources::add_block(&db, &ctx, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn delete_room_block_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(block_id): AppPath<Uuid>,
) -> DomainResult<StatusCode> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    resources::remove_block(&db, &ctx, block_id)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn get_studio_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
    AppQuery(query): AppQuery<GetStudioQuery>,
) -> DomainResult<Json<StudioOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = studio::get_studio(&db, &ctx, patient_id, query.view.as_deref())
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}
