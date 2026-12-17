//! Axum router for `/api/v1/agent-gateway/*` (exactly 8 routes, L2–L5).
//!
//! 1:1 Rust port of `pema/api/routers/agent_gateway.py`.
//! Every route puts its single-permission Ed25519 gateway extractor first so that requests fail
//! closed with `404 Not Found` immediately when `PEMA_AGENT_GATEWAY_PUBLIC_KEYS` is unset (L2).

use std::sync::OnceLock;

use axum::extract::State;
use axum::http::StatusCode;
use axum::middleware::from_fn_with_state;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::NaiveDate;
use crm_auth_http::agent_gateway_auth::{
    agent_gateway_gate_middleware, count_person_write, AgentAppointmentChangeCtx,
    AgentAppointmentReadCtx, AgentBookingCtx, AgentContactCtx, AgentRemindersCtx, AgentSlotsCtx,
};
use crm_auth_http::{AppJson, AppPath, AppQuery, CrmHttpState};
use crm_contracts::agent_gateway::{
    AgentAppointmentOut, AgentBooking, AgentCancel, AgentReschedule, ContactOut, ContactSave,
    FreeSlotsOut, ReminderOut,
};
use crm_contracts::errors::{DomainError, DomainResult};
use regex::Regex;
use serde::Deserialize;
use uuid::Uuid;

use crate::actions;

fn channel_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9_.:-]{1,64}$").expect("valid channel regex"))
}

fn external_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9_.:@=-]{1,128}$").expect("valid external_id regex"))
}

/// Validate `channel` path segment against `^[A-Za-z0-9_.:-]{1,64}$`.
pub fn validate_channel(channel: &str) -> DomainResult<()> {
    if channel_re().is_match(channel) {
        Ok(())
    } else {
        Err(DomainError::validation_failed(
            "Dữ liệu gửi lên không hợp lệ.",
        ))
    }
}

/// Validate `external_id` path segment against `^[A-Za-z0-9_.:@=-]{1,128}$`.
pub fn validate_external_id(external_id: &str) -> DomainResult<()> {
    if external_id_re().is_match(external_id) {
        Ok(())
    } else {
        Err(DomainError::validation_failed(
            "Dữ liệu gửi lên không hợp lệ.",
        ))
    }
}

fn validate_person_path(
    channel: &str,
    external_id: &str,
    request_id: &Option<String>,
) -> DomainResult<()> {
    validate_channel(channel).map_err(|e| e.with_request_id(request_id.clone()))?;
    validate_external_id(external_id).map_err(|e| e.with_request_id(request_id.clone()))?;
    Ok(())
}

fn default_days() -> i32 {
    1
}

fn default_duration_min() -> i32 {
    30
}

fn default_reminder_hours() -> i32 {
    26
}

/// Query parameters for `GET /agent-gateway/free-slots`.
#[derive(Debug, Deserialize)]
pub struct FreeSlotsQuery {
    pub day_from: NaiveDate,
    #[serde(default = "default_days")]
    pub days: i32,
    #[serde(default = "default_duration_min")]
    pub duration_min: i32,
}

/// Query parameters for `GET /agent-gateway/reminders`.
#[derive(Debug, Deserialize)]
pub struct RemindersQuery {
    #[serde(default = "default_reminder_hours")]
    pub hours: i32,
}

#[derive(Debug, Deserialize)]
struct PersonPath {
    channel: String,
    external_id: String,
}

#[derive(Debug, Deserialize)]
struct PersonAppointmentPath {
    channel: String,
    external_id: String,
    appointment_id: Uuid,
}

/// External agent gateway router exposing **strictly 8 routes** under `/agent-gateway` (L2, L5).
pub fn router() -> Router<CrmHttpState> {
    Router::new()
        .route("/agent-gateway/free-slots", get(get_free_slots_handler))
        .route(
            "/agent-gateway/contacts/:channel/:external_id",
            put(save_contact_handler),
        )
        .route(
            "/agent-gateway/contacts/:channel/:external_id/appointments",
            get(list_my_appointments_handler).post(book_appointment_handler),
        )
        .route(
            "/agent-gateway/contacts/:channel/:external_id/appointments/:appointment_id/confirm",
            post(confirm_appointment_handler),
        )
        .route(
            "/agent-gateway/contacts/:channel/:external_id/appointments/:appointment_id/reschedule",
            post(reschedule_appointment_handler),
        )
        .route(
            "/agent-gateway/contacts/:channel/:external_id/appointments/:appointment_id/cancel",
            post(cancel_appointment_handler),
        )
        .route("/agent-gateway/reminders", get(list_reminders_handler))
}

/// Same 8-route gateway router wrapped with [`agent_gateway_gate_middleware`] for standalone
/// mounting without `staff_session_middleware`.
pub fn router_with_gate(state: CrmHttpState) -> Router<CrmHttpState> {
    router().route_layer(from_fn_with_state(state, agent_gateway_gate_middleware))
}

async fn get_free_slots_handler(
    AgentSlotsCtx(principal): AgentSlotsCtx,
    State(state): State<CrmHttpState>,
    AppQuery(query): AppQuery<FreeSlotsQuery>,
) -> DomainResult<Json<FreeSlotsOut>> {
    if !(1..=14).contains(&query.days) || !(5..=480).contains(&query.duration_min) {
        return Err(
            DomainError::validation_failed("Dữ liệu gửi lên không hợp lệ.")
                .with_request_id(principal.ctx.request_id.clone()),
        );
    }
    let out = actions::free_slots(
        &state,
        &principal.ctx,
        query.day_from,
        query.days,
        query.duration_min,
    )
    .await
    .map_err(|err| err.with_request_id(principal.ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn save_contact_handler(
    AgentContactCtx(principal): AgentContactCtx,
    State(state): State<CrmHttpState>,
    AppPath(path): AppPath<PersonPath>,
    AppJson(body): AppJson<ContactSave>,
) -> DomainResult<Json<ContactOut>> {
    validate_person_path(&path.channel, &path.external_id, &principal.ctx.request_id)?;
    count_person_write(&state, &path.channel, &path.external_id)
        .map_err(|err| err.with_request_id(principal.ctx.request_id.clone()))?;

    let out = actions::save_contact(&state, &principal.ctx, &path.channel, &path.external_id, body)
        .await
        .map_err(|err| err.with_request_id(principal.ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn list_my_appointments_handler(
    AgentAppointmentReadCtx(principal): AgentAppointmentReadCtx,
    State(state): State<CrmHttpState>,
    AppPath(path): AppPath<PersonPath>,
) -> DomainResult<Json<Vec<AgentAppointmentOut>>> {
    validate_person_path(&path.channel, &path.external_id, &principal.ctx.request_id)?;

    let items =
        actions::my_appointments(&state, &principal.ctx, &path.channel, &path.external_id)
            .await
            .map_err(|err| err.with_request_id(principal.ctx.request_id.clone()))?;
    Ok(Json(items))
}

async fn book_appointment_handler(
    AgentBookingCtx(principal): AgentBookingCtx,
    State(state): State<CrmHttpState>,
    AppPath(path): AppPath<PersonPath>,
    AppJson(body): AppJson<AgentBooking>,
) -> DomainResult<(StatusCode, Json<AgentAppointmentOut>)> {
    validate_person_path(&path.channel, &path.external_id, &principal.ctx.request_id)?;
    count_person_write(&state, &path.channel, &path.external_id)
        .map_err(|err| err.with_request_id(principal.ctx.request_id.clone()))?;

    let created = actions::book(&state, &principal.ctx, &path.channel, &path.external_id, body)
        .await
        .map_err(|err| err.with_request_id(principal.ctx.request_id.clone()))?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn confirm_appointment_handler(
    AgentAppointmentChangeCtx(principal): AgentAppointmentChangeCtx,
    State(state): State<CrmHttpState>,
    AppPath(path): AppPath<PersonAppointmentPath>,
) -> DomainResult<Json<AgentAppointmentOut>> {
    validate_person_path(&path.channel, &path.external_id, &principal.ctx.request_id)?;
    count_person_write(&state, &path.channel, &path.external_id)
        .map_err(|err| err.with_request_id(principal.ctx.request_id.clone()))?;

    let out = actions::confirm(
        &state,
        &principal.ctx,
        &path.channel,
        &path.external_id,
        path.appointment_id,
    )
    .await
    .map_err(|err| err.with_request_id(principal.ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn reschedule_appointment_handler(
    AgentAppointmentChangeCtx(principal): AgentAppointmentChangeCtx,
    State(state): State<CrmHttpState>,
    AppPath(path): AppPath<PersonAppointmentPath>,
    AppJson(body): AppJson<AgentReschedule>,
) -> DomainResult<Json<AgentAppointmentOut>> {
    validate_person_path(&path.channel, &path.external_id, &principal.ctx.request_id)?;
    count_person_write(&state, &path.channel, &path.external_id)
        .map_err(|err| err.with_request_id(principal.ctx.request_id.clone()))?;

    let out = actions::reschedule(
        &state,
        &principal.ctx,
        &path.channel,
        &path.external_id,
        path.appointment_id,
        body,
    )
    .await
    .map_err(|err| err.with_request_id(principal.ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn cancel_appointment_handler(
    AgentAppointmentChangeCtx(principal): AgentAppointmentChangeCtx,
    State(state): State<CrmHttpState>,
    AppPath(path): AppPath<PersonAppointmentPath>,
    AppJson(body): AppJson<AgentCancel>,
) -> DomainResult<Json<AgentAppointmentOut>> {
    validate_person_path(&path.channel, &path.external_id, &principal.ctx.request_id)?;
    count_person_write(&state, &path.channel, &path.external_id)
        .map_err(|err| err.with_request_id(principal.ctx.request_id.clone()))?;

    let out = actions::cancel(
        &state,
        &principal.ctx,
        &path.channel,
        &path.external_id,
        path.appointment_id,
        body,
    )
    .await
    .map_err(|err| err.with_request_id(principal.ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn list_reminders_handler(
    AgentRemindersCtx(principal): AgentRemindersCtx,
    State(state): State<CrmHttpState>,
    AppQuery(query): AppQuery<RemindersQuery>,
) -> DomainResult<Json<Vec<ReminderOut>>> {
    if !(1..=48).contains(&query.hours) {
        return Err(
            DomainError::validation_failed("Dữ liệu gửi lên không hợp lệ.")
                .with_request_id(principal.ctx.request_id.clone()),
        );
    }
    let items = actions::reminders(&state, &principal.ctx, query.hours)
        .await
        .map_err(|err| err.with_request_id(principal.ctx.request_id.clone()))?;
    Ok(Json(items))
}
