//! The 10 CRM automation rules, profile calculation, Postgres store, runner, and admin service.
//!
//! Ported 1:1 from `pema/clinic/crm_rules/{dates,records,protocols,profile,rules,engine,store,sql_store,runner,admin}.py`.

pub mod admin;
pub mod dates;
pub mod engine;
pub mod profile;
pub mod protocols;
pub mod records;
pub mod rules;
pub mod runner;
pub mod sql_store;
pub mod store;

pub use admin::{changed_fields, require_rules_admin, CrmRuleAdminService, SqlCrmRuleAdminService};
pub use dates::{add_days, birthday_in_year, days_between, is_leap_year, next_birthday};
pub use engine::{
    build_candidates, clinic_today, reconcile, run_rules, task_key, DUE_HOUR,
    LONG_DORMANT_AFTER_DAYS, NO_SHOW_MIN_AGE_HOURS, PROTOCOL_WINDOW_DAYS, SUPERSEDED_RESOLUTION,
};
pub use profile::{
    compute_profile, latest_session, refresh_patient, to_profile_dto, upcoming, APPOINTMENT_SOURCE,
    APPOINTMENT_VISIT_REASON, DORMANT_AFTER_DAYS, RISK_IDLE_DAYS, RISK_OVERDUE_DAYS,
    SERVICE_PROTOCOL_SOURCE,
};
pub use protocols::{
    default_protocols, protocol_for, ProtocolConfig, DEFAULT_FOLLOWUP_DAYS, DEFAULT_PROTOCOL_NAME,
    DEFAULT_WINDOW_DAYS,
};
pub use records::{
    is_open_status, AppointmentSnapshot, AppointmentStatus, ClinicCrmData, ExistingTask,
    LifecycleStage, PatientCrmUpdate, PatientSnapshot, ProfileView, Reconciliation, RiskLevel,
    RulesOutcome, SessionSnapshot, TaskCandidate, INACTIVE_APPOINTMENT_STATUSES, OPEN_STATUSES,
};
pub use rules::{
    conditions_of, default_rule, default_rules, json_object, rule_from_row, RuleConfig,
    AUTOMATION_RULE_KEYS, LASER_PROTOCOL_ID, MARKETING_RULE_KEYS, PROTOCOL_RULE_KEYS,
};
pub use runner::{CrmRulesRunner, RunReport};
pub use sql_store::{seed_default_rules, seed_default_rules_pool, SqlCrmRuleStore};
pub use store::{CrmRuleStore, MemoryAuditEntry, MemoryCrmRuleStore, StoreChanges};
