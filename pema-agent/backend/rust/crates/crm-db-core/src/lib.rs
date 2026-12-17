//! Core PostgreSQL runtime access, audit logging, record-level scoping, shared SQL helpers, and
//! outbound agent event outbox/worker for Pema CRM.
//!
//! Uses runtime `sqlx::query` / `sqlx::query_as` / `sqlx::query_scalar` exclusively (no compile-time
//! `sqlx::query!` macros) and enforces boundary invariants L1–L5.

pub mod audit;
pub mod clinical_scope;
pub mod common;
pub mod db;
pub mod events;
pub mod scope;
pub mod shared;

pub use audit::{
    check_details, find_replay, find_replayed_entity, list_audit_logs, record, AuditLogFilter,
    FORBIDDEN_DETAIL_KEYS,
};
pub use clinical_scope::{
    current_media_consent, names_of, require_clinical_scope, MediaConsentRow,
    ASSIGNMENT_SCOPE_DENIED_MESSAGE, CLINICIAN_ROLES,
};
pub use common::{
    check_version, escape_like, is_check_violation, is_closed_period_error,
    is_foreign_key_violation, is_unique_violation, map_db_err, map_pure_domain_err, not_found,
    now_utc, today_vn, version_conflict, NOT_FOUND_MESSAGE, VERSION_CONFLICT_MESSAGE,
};
pub use db::ClinicDb;
pub use events::{
    current_messages_consent_tx, enqueue_appointment_event_tx, enqueue_person_event_tx,
    AgentEventWorker, AppointmentChange, AppointmentEventSnapshot, AppointmentWaker, DeliveryRound,
    APPOINTMENT_CHANGED_KIND, PERSON_CHANGED_KIND,
};
pub use scope::{
    can_open_patient, doctor_scope_user_id, is_doctor_restricted, require_patient_access,
    DOCTOR_SCOPE_DENIED_MESSAGE, FREE_APPOINTMENT_STATUSES,
};
pub use shared::{
    assignees, invoices, list_assignable_staff, load_assignable_user_tx, load_patient_tx,
    next_patient_code_tx, service_terms_snapshot_tx, set_order_payment_state_tx,
    sync_order_invoice_tx, AssignableUserRow, PatientRow, ServiceTermsSnapshot,
};
