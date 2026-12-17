//! Plain immutable inputs and outputs of the pure CRM rule engine.
//!
//! Ported 1:1 from `pema/clinic/crm_rules/records.py`.

use std::collections::HashMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use crm_contracts::appointments::AppointmentStatus;
use crm_contracts::common::{to_vn, VnDatetime};
use crm_contracts::crm::{RuleKey, TaskPriority, TaskStatus};
pub use crm_domain::profile::{LifecycleStage, RiskLevel};

use crate::crm_rules::protocols::ProtocolConfig;
use crate::crm_rules::rules::RuleConfig;

/// Task statuses considered open/active by the reconciliation pass.
pub const OPEN_STATUSES: [TaskStatus; 2] = [TaskStatus::Open, TaskStatus::Rescheduled];

/// Appointment statuses that no longer count as an active booking.
pub const INACTIVE_APPOINTMENT_STATUSES: [AppointmentStatus; 2] =
    [AppointmentStatus::Cancelled, AppointmentStatus::Missed];

/// Whether a task status is open (`open` or `rescheduled`).
pub const fn is_open_status(status: TaskStatus) -> bool {
    matches!(status, TaskStatus::Open | TaskStatus::Rescheduled)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub id: String,
    pub day: NaiveDate,
    pub protocol_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppointmentSnapshot {
    pub id: String,
    pub starts_at: VnDatetime,
    pub status: AppointmentStatus,
    pub cancelled_at: Option<VnDatetime>,
    pub missed_at: Option<VnDatetime>,
}

impl AppointmentSnapshot {
    /// Clinic-local day (`+07:00`) of the appointment.
    pub fn day(&self) -> NaiveDate {
        to_vn(self.starts_at).date_naive()
    }

    /// True when the appointment is neither `cancelled` nor `missed`.
    pub const fn active(&self) -> bool {
        !matches!(
            self.status,
            AppointmentStatus::Cancelled | AppointmentStatus::Missed
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatientSnapshot {
    pub id: Uuid,
    pub code: String,
    pub doctor_id: Option<Uuid>,
    pub cs_owner_id: Option<Uuid>,
    pub last_visit: Option<NaiveDate>,
    pub total_sessions: i32,
    pub completed_sessions: i32,
    pub sessions: Vec<SessionSnapshot>,
    pub appointments: Vec<AppointmentSnapshot>,
    pub birth_date: Option<NaiveDate>,
    pub marketing_opt_out: bool,
    pub recommendation_at: Option<NaiveDate>,
    pub expected_visit_source: Option<String>,
    pub expected_visit_reason: Option<String>,
    pub last_protocol_session_id: Option<String>,
    pub reactivated_at: Option<VnDatetime>,
    pub first_plan_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExistingTask {
    pub task_key: String,
    pub rule_key: RuleKey,
    pub status: TaskStatus,
}

/// A task the rules say should exist (candidate produced by one pure run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskCandidate {
    pub task_key: String,
    pub patient_id: Uuid,
    pub patient_code: String,
    pub rule_key: RuleKey,
    pub reason: String,
    pub priority: TaskPriority,
    pub created_at: VnDatetime,
    pub due_at: VnDatetime,
    pub owner_user_id: Option<Uuid>,
    pub suggested_action: String,
    pub source_event_id: String,
    pub related_appointment_id: Option<String>,
    pub related_plan_id: Option<String>,
}

/// What `refresh_patient` writes back when a protocol session sets a follow-up recommendation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatientCrmUpdate {
    pub patient_id: Uuid,
    pub recommendation_at: NaiveDate,
    pub expected_visit_source: String,
    pub expected_visit_reason: String,
    pub last_protocol_session_id: String,
}

/// Read model of `compute_profile`: derived from visits, plans and appointments, never stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileView {
    pub last_visit_at: Option<NaiveDate>,
    pub expected_next_visit_at: Option<NaiveDate>,
    pub expected_visit_source: Option<String>,
    pub expected_visit_reason: Option<String>,
    pub overdue_days: i64,
    pub lifecycle_stage: LifecycleStage,
    pub remaining: i32,
    pub risk_level: RiskLevel,
    pub age: i64,
    pub marketing_opt_out: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reconciliation {
    pub new_tasks: Vec<TaskCandidate>,
    pub superseded_keys: Vec<String>,
}

/// Everything one pure rule run decides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulesOutcome {
    pub today: NaiveDate,
    pub candidates: Vec<TaskCandidate>,
    pub new_tasks: Vec<TaskCandidate>,
    pub superseded_keys: Vec<String>,
    pub patient_updates: Vec<PatientCrmUpdate>,
    pub refreshed: Vec<PatientSnapshot>,
    pub profiles: HashMap<Uuid, ProfileView>,
}

/// Snapshot loaded by `CrmRuleStore::load` for one clinic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClinicCrmData {
    pub rules: Vec<RuleConfig>,
    pub patients: Vec<PatientSnapshot>,
    pub existing_tasks: Vec<ExistingTask>,
    pub protocols: HashMap<String, ProtocolConfig>,
}
