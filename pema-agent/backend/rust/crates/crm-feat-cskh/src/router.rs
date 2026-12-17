//! Axum router for CSKH tasks, contact activities, CRM segments/rules, and dashboard KPIs
//! (relative paths mounted under `/api/v1`).
//!
//! Matches 100% of HTTP methods, paths, query/body schemas, status codes, and DTOs in
//! `pema/api/routers/{crm,dashboard}.py` and `openapi.json`.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::NaiveDate;
use crm_auth_http::{AppJson, AppPath, AppQuery, AuthCtx, CrmHttpState};
use crm_contracts::common::Page;
use crm_contracts::crm::{
    CrmActivityCreate, CrmActivityOut, CrmRuleOut, CrmSegmentKey, CrmSegmentPatientOut,
    CrmSegmentsOut, CrmTaskOut, CrmTaskResolve, RuleKey, TaskStatus,
};
use crm_contracts::dashboard::{DashboardKpisOut, DashboardRange};
use crm_contracts::errors::DomainResult;
use crm_db_core::ClinicDb;
use crm_live::LiveEventType;
use serde::Deserialize;
use uuid::Uuid;

use crate::crm_overview;
use crate::crm_tasks::{self, ListActivitiesFilter, ListTasksFilter};
use crate::dashboard;

fn default_page_limit() -> i64 {
    50
}

/// Query parameters for `GET /api/v1/crm/tasks`.
#[derive(Debug, Deserialize)]
pub struct ListTasksQuery {
    #[serde(default)]
    pub task_status: Option<TaskStatus>,
    #[serde(default)]
    pub rule_key: Option<RuleKey>,
    #[serde(default)]
    pub owner_user_id: Option<Uuid>,
    #[serde(default)]
    pub patient_id: Option<Uuid>,
    #[serde(default)]
    pub due_by: Option<NaiveDate>,
    #[serde(default = "default_page_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

/// Query parameters for `GET /api/v1/crm/activities`.
#[derive(Debug, Deserialize)]
pub struct ListActivitiesQuery {
    #[serde(default)]
    pub patient_id: Option<Uuid>,
    #[serde(default)]
    pub task_id: Option<Uuid>,
    #[serde(default = "default_page_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

/// Query parameters for `GET /api/v1/crm/segments/:segment/patients`.
#[derive(Debug, Deserialize)]
pub struct ListSegmentPatientsQuery {
    #[serde(default = "default_page_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

/// Query parameters for `GET /api/v1/dashboard/kpis`.
#[derive(Debug, Deserialize)]
pub struct DashboardKpisQuery {
    #[serde(default)]
    pub range: DashboardRange,
}

/// Combined Axum router for `routers/crm.py` and `routers/dashboard.py` (relative paths under `/api/v1`).
pub fn router() -> Router<CrmHttpState> {
    Router::new()
        // crm.py
        .route("/crm/tasks", get(list_tasks_handler))
        .route("/crm/tasks/:task_id", get(get_task_handler))
        .route("/crm/tasks/:task_id/resolve", post(resolve_task_handler))
        .route(
            "/crm/activities",
            get(list_activities_handler).post(create_activity_handler),
        )
        .route("/crm/segments", get(get_segments_handler))
        .route(
            "/crm/segments/:segment/patients",
            get(list_segment_patients_handler),
        )
        .route("/crm/rules", get(list_crm_rules_handler))
        // dashboard.py
        .route("/dashboard/kpis", get(get_kpis_handler))
}

// ===== CRM tasks & activities handlers =====

async fn list_tasks_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppQuery(query): AppQuery<ListTasksQuery>,
) -> DomainResult<Json<Page<CrmTaskOut>>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let filter = ListTasksFilter {
        status: query.task_status,
        rule_key: query.rule_key,
        owner_user_id: query.owner_user_id,
        patient_id: query.patient_id,
        due_by: query.due_by,
        limit: query.limit,
        offset: query.offset,
    };
    let page = crm_tasks::list_tasks(&db, &ctx, &filter)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(page))
}

async fn get_task_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(task_id): AppPath<Uuid>,
) -> DomainResult<Json<CrmTaskOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let task = crm_tasks::get_task(&db, &ctx, task_id)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(task))
}

async fn resolve_task_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(task_id): AppPath<Uuid>,
    AppJson(body): AppJson<CrmTaskResolve>,
) -> DomainResult<Json<CrmTaskOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let outcome = crm_tasks::resolve_task(&db, &state.settings, &ctx, task_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;

    if !outcome.replayed {
        state
            .live
            .publisher
            .emit(LiveEventType::TasksChanged, Some(task_id));
        if let Some(appointment_id) = outcome.booked_appointment_id {
            state
                .live
                .publisher
                .emit(LiveEventType::AppointmentsChanged, Some(appointment_id));
            state.wake_appointments();
            if outcome.enqueued_agent_events > 0 {
                state.wake_agent_events();
            }
        }
    }

    Ok(Json(outcome.task))
}

async fn list_activities_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppQuery(query): AppQuery<ListActivitiesQuery>,
) -> DomainResult<Json<Page<CrmActivityOut>>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let filter = ListActivitiesFilter {
        patient_id: query.patient_id,
        task_id: query.task_id,
        limit: query.limit,
        offset: query.offset,
    };
    let page = crm_tasks::list_activities(&db, &ctx, &filter)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(page))
}

async fn create_activity_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(body): AppJson<CrmActivityCreate>,
) -> DomainResult<(StatusCode, Json<CrmActivityOut>)> {
    let linked_task_id = body.task_id;
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let created = crm_tasks::create_activity(&db, &ctx, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;

    if linked_task_id.is_some() {
        state
            .live
            .publisher
            .emit(LiveEventType::TasksChanged, linked_task_id);
    }

    Ok((StatusCode::CREATED, Json(created)))
}

// ===== CRM overview handlers =====

async fn get_segments_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
) -> DomainResult<Json<CrmSegmentsOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = crm_overview::segments(&db, &ctx)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}

async fn list_segment_patients_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(segment): AppPath<CrmSegmentKey>,
    AppQuery(query): AppQuery<ListSegmentPatientsQuery>,
) -> DomainResult<Json<Page<CrmSegmentPatientOut>>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let page = crm_overview::segment_patients(&db, &ctx, segment, query.limit, query.offset)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(page))
}

async fn list_crm_rules_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
) -> DomainResult<Json<Vec<CrmRuleOut>>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let rules = crm_overview::list_rules(&db, &ctx)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(rules))
}

// ===== Dashboard KPIs handler =====

async fn get_kpis_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppQuery(query): AppQuery<DashboardKpisQuery>,
) -> DomainResult<Json<DashboardKpisOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let out = dashboard::kpis(&db, &ctx, query.range)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(out))
}
