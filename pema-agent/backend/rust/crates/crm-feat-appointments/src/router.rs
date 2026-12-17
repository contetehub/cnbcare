//! Axum router for `/api/v1/appointments*` (1:1 port of `pema/api/routers/appointments.py`).

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::NaiveDate;
use crm_auth_http::{AppJson, AppPath, AppQuery, AuthCtx, CrmHttpState};
use crm_contracts::appointments::{
    AppointmentCreate, AppointmentOut, AppointmentStatus, AppointmentTransition, AppointmentUpdate,
    FreeSlotOut, ScheduleOut, ScheduleView,
};
use crm_contracts::common::{Page, VnDatetime};
use crm_contracts::errors::{DomainError, DomainResult};
use serde::Deserialize;
use uuid::Uuid;

use crate::actions::{self, ListAppointmentsFilter};

fn default_limit() -> i64 {
    50
}

fn default_schedule_view() -> ScheduleView {
    ScheduleView::Day
}

fn default_duration_min() -> i32 {
    30
}

/// Query parameters for `GET /appointments`.
#[derive(Debug, Deserialize)]
pub struct ListAppointmentsQuery {
    #[serde(default, with = "crm_contracts::common::opt_vn_datetime")]
    pub starts_from: Option<VnDatetime>,
    #[serde(default, with = "crm_contracts::common::opt_vn_datetime")]
    pub starts_to: Option<VnDatetime>,
    #[serde(default)]
    pub patient_id: Option<Uuid>,
    #[serde(default)]
    pub doctor_id: Option<Uuid>,
    #[serde(default)]
    pub appointment_status: Option<AppointmentStatus>,
    #[serde(default = "default_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

/// Query parameters for `GET /appointments/schedule`.
#[derive(Debug, Deserialize)]
pub struct ScheduleQuery {
    pub day: NaiveDate,
    #[serde(default = "default_schedule_view")]
    pub view: ScheduleView,
    #[serde(default)]
    pub doctor_id: Option<Uuid>,
}

/// Query parameters for `GET /appointments/free-slot`.
#[derive(Debug, Deserialize)]
pub struct FreeSlotQuery {
    pub patient_id: Uuid,
    pub day: NaiveDate,
    #[serde(default)]
    pub doctor_id: Option<Uuid>,
    #[serde(default = "default_duration_min")]
    pub duration_min: i32,
}

/// Appointments router (relative paths mounted under `/api/v1`).
pub fn router() -> Router<CrmHttpState> {
    Router::new()
        .route(
            "/appointments",
            get(list_appointments_handler).post(create_appointment_handler),
        )
        .route("/appointments/schedule", get(get_schedule_handler))
        .route("/appointments/free-slot", get(get_free_slot_handler))
        .route(
            "/appointments/:appointment_id",
            get(get_appointment_handler).patch(update_appointment_handler),
        )
        .route(
            "/appointments/:appointment_id/confirm",
            post(confirm_appointment_handler),
        )
        .route(
            "/appointments/:appointment_id/check-in",
            post(check_in_appointment_handler),
        )
        .route(
            "/appointments/:appointment_id/start",
            post(start_appointment_handler),
        )
        .route(
            "/appointments/:appointment_id/complete",
            post(complete_appointment_handler),
        )
        .route(
            "/appointments/:appointment_id/cancel",
            post(cancel_appointment_handler),
        )
        .route(
            "/appointments/:appointment_id/miss",
            post(miss_appointment_handler),
        )
}

async fn list_appointments_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppQuery(query): AppQuery<ListAppointmentsQuery>,
) -> DomainResult<Json<Page<AppointmentOut>>> {
    if !(1..=200).contains(&query.limit) || query.offset < 0 {
        return Err(
            DomainError::validation_failed("Dữ liệu gửi lên không hợp lệ.")
                .with_request_id(ctx.request_id.clone()),
        );
    }
    let filter = ListAppointmentsFilter {
        starts_from: query.starts_from,
        starts_to: query.starts_to,
        patient_id: query.patient_id,
        doctor_id: query.doctor_id,
        status: query.appointment_status,
        limit: query.limit,
        offset: query.offset,
    };
    let page = actions::list_appointments(&state, &ctx, &filter)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(page))
}

async fn get_schedule_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppQuery(query): AppQuery<ScheduleQuery>,
) -> DomainResult<Json<ScheduleOut>> {
    let out = actions::list_schedule(&state, &ctx, query.day, query.view, query.doctor_id)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn get_free_slot_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppQuery(query): AppQuery<FreeSlotQuery>,
) -> DomainResult<Json<FreeSlotOut>> {
    if !(5..=480).contains(&query.duration_min) {
        return Err(
            DomainError::validation_failed("Dữ liệu gửi lên không hợp lệ.")
                .with_request_id(ctx.request_id.clone()),
        );
    }
    let out = actions::find_free_slot(
        &state,
        &ctx,
        query.patient_id,
        query.doctor_id,
        query.day,
        query.duration_min,
    )
    .await
    .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn create_appointment_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(body): AppJson<AppointmentCreate>,
) -> DomainResult<(StatusCode, Json<AppointmentOut>)> {
    let created = actions::create_appointment(&state, &ctx, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn get_appointment_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(appointment_id): AppPath<Uuid>,
) -> DomainResult<Json<AppointmentOut>> {
    let out = actions::get_appointment(&state, &ctx, appointment_id)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn update_appointment_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(appointment_id): AppPath<Uuid>,
    AppJson(body): AppJson<AppointmentUpdate>,
) -> DomainResult<Json<AppointmentOut>> {
    let out = actions::update_appointment(&state, &ctx, appointment_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn confirm_appointment_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(appointment_id): AppPath<Uuid>,
    AppJson(body): AppJson<AppointmentTransition>,
) -> DomainResult<Json<AppointmentOut>> {
    let out = actions::confirm_appointment(&state, &ctx, appointment_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn check_in_appointment_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(appointment_id): AppPath<Uuid>,
    AppJson(body): AppJson<AppointmentTransition>,
) -> DomainResult<Json<AppointmentOut>> {
    let out = actions::check_in_appointment(&state, &ctx, appointment_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn start_appointment_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(appointment_id): AppPath<Uuid>,
    AppJson(body): AppJson<AppointmentTransition>,
) -> DomainResult<Json<AppointmentOut>> {
    let out = actions::start_appointment(&state, &ctx, appointment_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn complete_appointment_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(appointment_id): AppPath<Uuid>,
    AppJson(body): AppJson<AppointmentTransition>,
) -> DomainResult<Json<AppointmentOut>> {
    let out = actions::complete_appointment(&state, &ctx, appointment_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn cancel_appointment_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(appointment_id): AppPath<Uuid>,
    AppJson(body): AppJson<AppointmentTransition>,
) -> DomainResult<Json<AppointmentOut>> {
    let out = actions::cancel_appointment(&state, &ctx, appointment_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn miss_appointment_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(appointment_id): AppPath<Uuid>,
    AppJson(body): AppJson<AppointmentTransition>,
) -> DomainResult<Json<AppointmentOut>> {
    let out = actions::miss_appointment(&state, &ctx, appointment_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}
