//! Database row structs and pure DTO mappers for patients, Patient 360, and consents.
//!
//! 1:1 Rust port of `pema/clinic/actions/_mappers.py` and the Patient 360 subset of
//! `pema/clinic/actions/_care_mappers.py`.

use std::str::FromStr;

use chrono::{DateTime, NaiveDate, Utc};
use crm_contracts::appointments::{AppointmentOut, AppointmentStatus};
use crm_contracts::common::to_vn;
use crm_contracts::crm::{
    CrmActivityOut, CrmChannel, CrmOutcome, CrmProfile as WireCrmProfile, CrmTaskOut, RuleKey,
    TaskPriority, TaskStatus,
};
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::patients::{
    ConsentKind, ConsentOut, EpisodeOut, PatientOut, TreatmentPlanOut, TreatmentSessionOut,
};
use crm_contracts::{has_permission, ActionContext, Permission};
use crm_db_core::PatientRow;
use crm_domain::profile::CrmProfile as DomainCrmProfile;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, Row};
use uuid::Uuid;

/// Convert a [`PatientRow`] and resolved staff display names into wire DTO [`PatientOut`].
pub fn patient_out(
    row: &PatientRow,
    doctor_name: Option<String>,
    cs_owner_name: Option<String>,
) -> DomainResult<PatientOut> {
    row.to_out(doctor_name, cs_owner_name)
}

/// True when the caller holds any finance permission (`finance.read`, `finance.collect`, or
/// `finance.write`) and may see fixed prices on treatment plans.
pub fn plan_money_visible(ctx: &ActionContext) -> bool {
    has_permission(ctx, Permission::FinanceRead)
        || has_permission(ctx, Permission::FinanceCollect)
        || has_permission(ctx, Permission::FinanceWrite)
}

/// Convert a pure domain [`DomainCrmProfile`] into wire DTO [`WireCrmProfile`].
pub fn crm_profile_out(profile: DomainCrmProfile) -> WireCrmProfile {
    WireCrmProfile {
        lifecycle_stage: profile.lifecycle_stage.as_str().to_string(),
        last_visit_at: profile.last_visit_at,
        expected_next_visit_at: profile.expected_next_visit_at,
        expected_visit_source: profile.expected_visit_source,
        overdue_days: i32::try_from(profile.overdue_days.max(0)).unwrap_or(i32::MAX),
        remaining_sessions: i32::try_from(profile.remaining_sessions.max(0)).unwrap_or(i32::MAX),
        risk_level: profile.risk_level.as_str().to_string(),
        marketing_opt_out: profile.marketing_opt_out,
    }
}

/// Row of `clinic.episode`.
#[derive(Debug, Clone)]
pub struct EpisodeRow {
    pub id: Uuid,
    pub title: String,
    pub status: String,
    pub started_on: NaiveDate,
    pub closed_on: Option<NaiveDate>,
}

impl<'r> FromRow<'r, PgRow> for EpisodeRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            title: row.try_get("title")?,
            status: row.try_get("status")?,
            started_on: row.try_get("started_on")?,
            closed_on: row.try_get("closed_on")?,
        })
    }
}

pub fn episode_out(row: &EpisodeRow) -> EpisodeOut {
    EpisodeOut {
        id: row.id,
        title: row.title.clone(),
        status: row.status.clone(),
        started_on: row.started_on,
        closed_on: row.closed_on,
    }
}

/// Row of `clinic.treatment_plan`.
#[derive(Debug, Clone)]
pub struct TreatmentPlanRow {
    pub id: Uuid,
    pub episode_id: Option<Uuid>,
    pub service_code: String,
    pub title: String,
    pub total_sessions: i32,
    pub completed_sessions: i32,
    pub status: String,
    pub goal: Option<String>,
    pub doctor_id: Option<Uuid>,
    pub version: i32,
    pub unit_price_vnd: Option<i64>,
    pub discount_vnd: Option<i64>,
    pub agreed_price_vnd: Option<i64>,
    pub service_terms_version: Option<i32>,
}

impl<'r> FromRow<'r, PgRow> for TreatmentPlanRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            episode_id: row.try_get("episode_id")?,
            service_code: row.try_get("service_code")?,
            title: row.try_get("title")?,
            total_sessions: row.try_get("total_sessions")?,
            completed_sessions: row.try_get("completed_sessions")?,
            status: row.try_get("status")?,
            goal: row.try_get("goal")?,
            doctor_id: row.try_get("doctor_id")?,
            version: row.try_get("version")?,
            unit_price_vnd: row.try_get("unit_price_vnd")?,
            discount_vnd: row.try_get("discount_vnd")?,
            agreed_price_vnd: row.try_get("agreed_price_vnd")?,
            service_terms_version: row.try_get("service_terms_version")?,
        })
    }
}

/// Convert [`TreatmentPlanRow`] to [`TreatmentPlanOut`]. Price fields are hidden unless `money` is
/// true (`plan_money_visible`).
pub fn plan_out(row: &TreatmentPlanRow, money: bool) -> TreatmentPlanOut {
    TreatmentPlanOut {
        id: row.id,
        episode_id: row.episode_id,
        service_code: row.service_code.clone(),
        title: row.title.clone(),
        total_sessions: row.total_sessions,
        completed_sessions: row.completed_sessions,
        status: row.status.clone(),
        goal: row.goal.clone(),
        doctor_id: row.doctor_id,
        version: row.version,
        unit_price_vnd: if money { row.unit_price_vnd } else { None },
        discount_vnd: if money { row.discount_vnd } else { None },
        agreed_price_vnd: if money { row.agreed_price_vnd } else { None },
        service_terms_version: if money {
            row.service_terms_version
        } else {
            None
        },
    }
}

/// Light row of `clinic.treatment_session` (no clinical note/aftercare text).
#[derive(Debug, Clone)]
pub struct TreatmentSessionRow {
    pub id: Uuid,
    pub plan_id: Option<Uuid>,
    pub performed_at: DateTime<Utc>,
    pub doctor_id: Option<Uuid>,
    pub protocol_id: Option<String>,
    pub title: String,
    pub status: String,
    pub session_type: Option<String>,
    pub region: Option<String>,
    pub view: Option<String>,
    pub next_visit_on: Option<NaiveDate>,
    pub reviewed: bool,
    pub version: i32,
}

impl<'r> FromRow<'r, PgRow> for TreatmentSessionRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            plan_id: row.try_get("plan_id")?,
            performed_at: row.try_get("performed_at")?,
            doctor_id: row.try_get("doctor_id")?,
            protocol_id: row.try_get("protocol_id")?,
            title: row.try_get("title")?,
            status: row.try_get("status")?,
            session_type: row.try_get("session_type")?,
            region: row.try_get("region")?,
            view: row.try_get("view")?,
            next_visit_on: row.try_get("next_visit_on")?,
            reviewed: row.try_get("reviewed")?,
            version: row.try_get("version")?,
        })
    }
}

pub fn session_out(row: &TreatmentSessionRow) -> TreatmentSessionOut {
    TreatmentSessionOut {
        id: row.id,
        plan_id: row.plan_id,
        performed_at: to_vn(row.performed_at),
        doctor_id: row.doctor_id,
        protocol_id: row.protocol_id.clone(),
        title: row.title.clone(),
        status: row.status.clone(),
        session_type: row.session_type.clone(),
        region: row.region.clone(),
        view: row.view.clone(),
        next_visit_on: row.next_visit_on,
        reviewed: row.reviewed,
        version: row.version,
    }
}

/// Row of `clinic.appointment`.
#[derive(Debug, Clone)]
pub struct AppointmentRow {
    pub id: Uuid,
    pub patient_id: Uuid,
    pub doctor_id: Option<Uuid>,
    pub room_id: Option<Uuid>,
    pub starts_at: DateTime<Utc>,
    pub duration_min: i32,
    pub status: String,
    pub note: Option<String>,
    pub cancel_reason: Option<String>,
    pub cancelled_at: Option<DateTime<Utc>>,
    pub missed_at: Option<DateTime<Utc>>,
    pub created_by: Option<Uuid>,
    pub version: i32,
}

impl<'r> FromRow<'r, PgRow> for AppointmentRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            patient_id: row.try_get("patient_id")?,
            doctor_id: row.try_get("doctor_id")?,
            room_id: row.try_get("room_id")?,
            starts_at: row.try_get("starts_at")?,
            duration_min: row.try_get("duration_min")?,
            status: row.try_get("status")?,
            note: row.try_get("note")?,
            cancel_reason: row.try_get("cancel_reason")?,
            cancelled_at: row.try_get("cancelled_at")?,
            missed_at: row.try_get("missed_at")?,
            created_by: row.try_get("created_by")?,
            version: row.try_get("version")?,
        })
    }
}

pub fn appointment_out(row: &AppointmentRow, patient_code: &str) -> DomainResult<AppointmentOut> {
    let status = AppointmentStatus::from_str(&row.status).map_err(|_| {
        tracing::error!(status = %row.status, "invalid appointment status stored in DB");
        DomainError::internal("Dữ liệu lịch hẹn không hợp lệ.")
    })?;
    Ok(AppointmentOut {
        id: row.id,
        patient_id: row.patient_id,
        patient_code: patient_code.to_string(),
        doctor_id: row.doctor_id,
        room_id: row.room_id,
        starts_at: to_vn(row.starts_at),
        duration_min: row.duration_min,
        status,
        note: row.note.clone(),
        cancel_reason: row.cancel_reason.clone(),
        cancelled_at: row.cancelled_at.map(to_vn),
        missed_at: row.missed_at.map(to_vn),
        created_by: row.created_by,
        version: row.version,
    })
}

/// Row of `clinic.crm_task` joined with owner `display_name`.
#[derive(Debug, Clone)]
pub struct CrmTaskRow {
    pub id: Uuid,
    pub patient_id: Uuid,
    pub rule_key: String,
    pub task_key: String,
    pub reason: String,
    pub priority: String,
    pub status: String,
    pub owner_user_id: Option<Uuid>,
    pub owner_name: Option<String>,
    pub due_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub suggested_action: String,
    pub source_event_id: Option<String>,
    pub related_appointment_id: Option<Uuid>,
    pub resolution: Option<String>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub version: i32,
}

impl<'r> FromRow<'r, PgRow> for CrmTaskRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            patient_id: row.try_get("patient_id")?,
            rule_key: row.try_get("rule_key")?,
            task_key: row.try_get("task_key")?,
            reason: row.try_get("reason")?,
            priority: row.try_get("priority")?,
            status: row.try_get("status")?,
            owner_user_id: row.try_get("owner_user_id")?,
            owner_name: row.try_get("owner_name")?,
            due_at: row.try_get("due_at")?,
            created_at: row.try_get("created_at")?,
            suggested_action: row.try_get("suggested_action")?,
            source_event_id: row.try_get("source_event_id")?,
            related_appointment_id: row.try_get("related_appointment_id")?,
            resolution: row.try_get("resolution")?,
            resolved_at: row.try_get("resolved_at")?,
            version: row.try_get("version")?,
        })
    }
}

pub fn task_out(row: &CrmTaskRow, patient_code: &str) -> DomainResult<CrmTaskOut> {
    let rule_key = RuleKey::from_str(&row.rule_key).map_err(|_| {
        tracing::error!(rule_key = %row.rule_key, "invalid rule_key stored in clinic.crm_task");
        DomainError::internal("Dữ liệu công việc CSKH không hợp lệ.")
    })?;
    let priority = TaskPriority::from_str(&row.priority).map_err(|_| {
        tracing::error!(priority = %row.priority, "invalid priority stored in clinic.crm_task");
        DomainError::internal("Dữ liệu công việc CSKH không hợp lệ.")
    })?;
    let status = TaskStatus::from_str(&row.status).map_err(|_| {
        tracing::error!(status = %row.status, "invalid status stored in clinic.crm_task");
        DomainError::internal("Dữ liệu công việc CSKH không hợp lệ.")
    })?;
    Ok(CrmTaskOut {
        id: row.id,
        patient_id: row.patient_id,
        patient_code: patient_code.to_string(),
        rule_key,
        task_key: row.task_key.clone(),
        reason: row.reason.clone(),
        priority,
        status,
        owner_user_id: row.owner_user_id,
        owner_name: row.owner_name.clone(),
        due_at: to_vn(row.due_at),
        created_at: to_vn(row.created_at),
        suggested_action: row.suggested_action.clone(),
        source_event_id: row.source_event_id.clone(),
        related_appointment_id: row.related_appointment_id,
        resolution: row.resolution.clone(),
        resolved_at: row.resolved_at.map(to_vn),
        version: row.version,
    })
}

/// Row of `clinic.crm_activity` joined with actor `display_name`.
#[derive(Debug, Clone)]
pub struct CrmActivityRow {
    pub id: Uuid,
    pub patient_id: Uuid,
    pub task_id: Option<Uuid>,
    pub kind: String,
    pub channel: String,
    pub outcome: Option<String>,
    pub note: String,
    pub actor_user_id: Option<Uuid>,
    pub actor_name: Option<String>,
    pub occurred_at: DateTime<Utc>,
    pub next_action_at: Option<DateTime<Utc>>,
    pub related_appointment_id: Option<Uuid>,
}

impl<'r> FromRow<'r, PgRow> for CrmActivityRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            patient_id: row.try_get("patient_id")?,
            task_id: row.try_get("task_id")?,
            kind: row.try_get("kind")?,
            channel: row.try_get("channel")?,
            outcome: row.try_get("outcome")?,
            note: row.try_get("note")?,
            actor_user_id: row.try_get("actor_user_id")?,
            actor_name: row.try_get("actor_name")?,
            occurred_at: row.try_get("occurred_at")?,
            next_action_at: row.try_get("next_action_at")?,
            related_appointment_id: row.try_get("related_appointment_id")?,
        })
    }
}

pub fn activity_out(row: &CrmActivityRow) -> DomainResult<CrmActivityOut> {
    let channel = CrmChannel::from_str(&row.channel).map_err(|_| {
        tracing::error!(channel = %row.channel, "invalid channel stored in clinic.crm_activity");
        DomainError::internal("Dữ liệu tương tác CSKH không hợp lệ.")
    })?;
    let outcome = match row.outcome.as_deref().filter(|s| !s.is_empty()) {
        Some(raw) => Some(CrmOutcome::from_str(raw).map_err(|_| {
            tracing::error!(outcome = %raw, "invalid outcome stored in clinic.crm_activity");
            DomainError::internal("Dữ liệu tương tác CSKH không hợp lệ.")
        })?),
        None => None,
    };
    Ok(CrmActivityOut {
        id: row.id,
        patient_id: row.patient_id,
        task_id: row.task_id,
        kind: row.kind.clone(),
        channel,
        outcome,
        note: row.note.clone(),
        actor_user_id: row.actor_user_id,
        actor_name: row.actor_name.clone(),
        occurred_at: to_vn(row.occurred_at),
        next_action_at: row.next_action_at.map(to_vn),
        related_appointment_id: row.related_appointment_id,
    })
}

/// Row of `clinic.consent`.
#[derive(Debug, Clone)]
pub struct ConsentRow {
    pub id: Uuid,
    pub kind: String,
    pub granted: bool,
    pub granted_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub source: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl<'r> FromRow<'r, PgRow> for ConsentRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            kind: row.try_get("kind")?,
            granted: row.try_get("granted")?,
            granted_at: row.try_get("granted_at")?,
            revoked_at: row.try_get("revoked_at")?,
            source: row.try_get("source")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

pub fn consent_out(row: &ConsentRow) -> DomainResult<ConsentOut> {
    let kind = ConsentKind::from_str(&row.kind).map_err(|_| {
        tracing::error!(kind = %row.kind, "invalid consent kind stored in clinic.consent");
        DomainError::internal("Dữ liệu đồng ý không hợp lệ.")
    })?;
    Ok(ConsentOut {
        id: row.id,
        kind,
        granted: row.granted,
        granted_at: row.granted_at.map(to_vn),
        revoked_at: row.revoked_at.map(to_vn),
        source: row.source.clone(),
    })
}
