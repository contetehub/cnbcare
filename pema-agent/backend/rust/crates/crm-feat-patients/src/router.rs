//! Axum router for patients, Patient 360, consents, assignable staff, audit logs, CRM rules
//! admin, and staff guide (mounted under `/api/v1`).
//!
//! Matches 100% of HTTP methods, paths, query/body schemas, status codes, and DTOs in
//! `pema/api/routers/{patients,staff,admin_audit,admin_crm_rules,guide}.py` and `openapi.json`.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use chrono::Utc;
use crm_auth_http::extractors::VALIDATION_FAILED_MESSAGE;
use crm_auth_http::{AppJson, AppPath, AppQuery, AuthCtx, CrmHttpState};
use crm_contracts::admin::AuditLogOut;
use crm_contracts::auth::AssignableStaffOut;
use crm_contracts::common::{Page, VnDatetime};
use crm_contracts::crm::{CrmRuleOut, CrmRuleUpdate, RuleKey};
use crm_contracts::errors::{DomainError, DomainResult, ErrorCode};
use crm_contracts::guide::{
    GuideArticle, GuideArticleSummary, GuideAskRequest, GuideAskResponse, GuideTagsUpdate,
};
use crm_contracts::patient_profile::PatientListView;
use crm_contracts::patients::{
    ConsentCreate, ConsentOut, Patient360, PatientCreate, PatientOut, PatientUpdate,
};
use crm_db_core::{list_assignable_staff, list_audit_logs, AuditLogFilter, ClinicDb};
use crm_rules_data::crm_rules::admin::{CrmRuleAdminService, SqlCrmRuleAdminService};
use crm_rules_data::guide::actions as guide_actions;
use serde::Deserialize;
use uuid::Uuid;

use crate::actions::patients::ListPatientsFilter;
use crate::actions::{consents, patient_360, patients};

const STAFF_ASSIGNABLE_RATE_LIMITED_MESSAGE: &str =
    "Tải danh sách nhân viên quá nhiều lần. Vui lòng đợi một phút.";

fn default_page_limit() -> i64 {
    50
}

/// Query parameters for `GET /api/v1/patients`.
#[derive(Debug, Deserialize)]
pub struct ListPatientsQuery {
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub doctor_id: Option<Uuid>,
    #[serde(default)]
    pub cs_owner_id: Option<Uuid>,
    #[serde(default)]
    pub view: PatientListView,
    #[serde(default = "default_page_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

/// Query parameters for `GET /api/v1/admin/logs/audit`.
#[derive(Debug, Deserialize)]
pub struct ListAuditLogsQuery {
    #[serde(default)]
    pub actor_user_id: Option<Uuid>,
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub entity_type: Option<String>,
    #[serde(default, with = "crm_contracts::common::opt_vn_datetime")]
    pub occurred_from: Option<VnDatetime>,
    #[serde(default, with = "crm_contracts::common::opt_vn_datetime")]
    pub occurred_to: Option<VnDatetime>,
    #[serde(default = "default_page_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

/// Combined Axum router for Wave 2 `crm-feat-patients` (mounted under `/api/v1`).
pub fn router() -> Router<CrmHttpState> {
    Router::new()
        // patients.py
        .route(
            "/patients",
            get(list_patients_handler).post(create_patient_handler),
        )
        .route(
            "/patients/:patient_id",
            get(get_patient_handler).patch(update_patient_handler),
        )
        .route("/patients/:patient_id/360", get(get_patient_360_handler))
        .route(
            "/patients/:patient_id/consents",
            get(list_consents_handler).post(record_consent_handler),
        )
        // staff.py
        .route("/staff/assignable", get(list_assignable_staff_handler))
        // admin_audit.py
        .route("/admin/logs/audit", get(list_audit_logs_handler))
        // admin_crm_rules.py
        .route("/admin/rules", get(list_rules_handler))
        .route("/admin/rules/:rule_key", patch(update_rule_handler))
        // guide.py
        .route("/guide/articles", get(list_guide_articles_handler))
        .route("/guide/articles/:article_id", get(get_guide_article_handler))
        .route(
            "/guide/articles/:article_id/tags",
            put(set_guide_article_tags_handler),
        )
        .route("/guide/ask", post(ask_guide_handler))
}

// ===== Patients handlers =====

async fn list_patients_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppQuery(query): AppQuery<ListPatientsQuery>,
) -> DomainResult<Json<Page<PatientOut>>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let filter = ListPatientsFilter {
        q: query.q,
        doctor_id: query.doctor_id,
        cs_owner_id: query.cs_owner_id,
        view: query.view,
        limit: query.limit,
        offset: query.offset,
    };
    let page = patients::list_patients(&db, &ctx, &filter)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(page))
}

async fn create_patient_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(body): AppJson<PatientCreate>,
) -> DomainResult<(StatusCode, Json<PatientOut>)> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let created = patients::create_patient(&db, &ctx, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn get_patient_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
) -> DomainResult<Json<PatientOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let patient = patients::get_patient(&db, &ctx, patient_id)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(patient))
}

async fn update_patient_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
    AppJson(body): AppJson<PatientUpdate>,
) -> DomainResult<Json<PatientOut>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let updated = patients::update_patient(&db, &ctx, patient_id, body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(updated))
}

async fn get_patient_360_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
) -> DomainResult<Json<Patient360>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let dto = patient_360::get_patient_360(&db, &ctx, patient_id)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(dto))
}

async fn list_consents_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
) -> DomainResult<Json<Vec<ConsentOut>>> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let items = consents::list_consents(&db, &ctx, patient_id)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(items))
}

async fn record_consent_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(patient_id): AppPath<Uuid>,
    AppJson(body): AppJson<ConsentCreate>,
) -> DomainResult<(StatusCode, Json<ConsentOut>)> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let (created, enqueued) =
        consents::record_consent(&db, &state.settings, &ctx, patient_id, body)
            .await
            .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    if enqueued > 0 {
        state.wake_agent_events();
    }
    Ok((StatusCode::CREATED, Json(created)))
}

// ===== Staff handlers =====

async fn list_assignable_staff_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
) -> DomainResult<Json<Vec<AssignableStaffOut>>> {
    let bucket = format!("staff-assignable:{:?}", ctx.actor_user_id);
    if !state.read_rate_limiter.allow(&bucket) {
        return Err(
            DomainError::new(ErrorCode::RateLimited, STAFF_ASSIGNABLE_RATE_LIMITED_MESSAGE)
                .with_request_id(ctx.request_id.clone()),
        );
    }
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let items = list_assignable_staff(&db, &ctx)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(items))
}

// ===== Admin audit handlers =====

async fn list_audit_logs_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppQuery(query): AppQuery<ListAuditLogsQuery>,
) -> DomainResult<Json<Page<AuditLogOut>>> {
    if !(1..=200).contains(&query.limit) || query.offset < 0 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE)
            .with_request_id(ctx.request_id.clone()));
    }
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let filter = AuditLogFilter {
        actor_user_id: query.actor_user_id,
        action: query.action,
        entity_type: query.entity_type,
        occurred_from: query.occurred_from.map(|dt| dt.with_timezone(&Utc)),
        occurred_to: query.occurred_to.map(|dt| dt.with_timezone(&Utc)),
        limit: query.limit,
        offset: query.offset,
    };
    let page = list_audit_logs(&db, &ctx, &filter)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(page))
}

// ===== Admin CRM rules handlers =====

async fn list_rules_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
) -> DomainResult<Json<Vec<CrmRuleOut>>> {
    let service = SqlCrmRuleAdminService::new(state.pool.clone());
    let rules = service
        .list_rules(&ctx)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(rules))
}

async fn update_rule_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(rule_key): AppPath<RuleKey>,
    AppJson(body): AppJson<CrmRuleUpdate>,
) -> DomainResult<Json<CrmRuleOut>> {
    if let Some(delay) = body.delay_days {
        if delay > 730 {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE)
                .with_request_id(ctx.request_id.clone()));
        }
    }
    if let Some(ref action) = body.suggested_action {
        if action.chars().count() > 500 {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE)
                .with_request_id(ctx.request_id.clone()));
        }
    }
    let service = SqlCrmRuleAdminService::new(state.pool.clone());
    let updated = service
        .update_rule(&ctx, rule_key, &body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(updated))
}

// ===== Guide handlers =====

async fn list_guide_articles_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
) -> DomainResult<Json<Vec<GuideArticleSummary>>> {
    let items = guide_actions::list_articles(&state.pool, &ctx)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(items))
}

async fn get_guide_article_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(article_id): AppPath<String>,
) -> DomainResult<Json<GuideArticle>> {
    let article = guide_actions::get_article(&state.pool, &ctx, &article_id)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(article))
}

async fn set_guide_article_tags_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppPath(article_id): AppPath<String>,
    AppJson(body): AppJson<GuideTagsUpdate>,
) -> DomainResult<Json<GuideArticleSummary>> {
    if body.tags.len() > 10 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE)
            .with_request_id(ctx.request_id.clone()));
    }
    for tag in &body.tags {
        let len = tag.trim().chars().count();
        if len == 0 || len > 40 {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE)
                .with_request_id(ctx.request_id.clone()));
        }
    }
    let summary = guide_actions::set_tags(&state.pool, &ctx, &article_id, &body)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(summary))
}

async fn ask_guide_handler(
    State(state): State<CrmHttpState>,
    AuthCtx(ctx): AuthCtx,
    AppJson(body): AppJson<GuideAskRequest>,
) -> DomainResult<Json<GuideAskResponse>> {
    let q_len = body.question.chars().count();
    if q_len == 0 || q_len > 500 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE)
            .with_request_id(ctx.request_id.clone()));
    }
    let response = guide_actions::ask(&state.pool, &ctx, &body.question)
        .await
        .map_err(|err| err.with_request_id(ctx.request_id.clone()))?;
    Ok(Json(response))
}
