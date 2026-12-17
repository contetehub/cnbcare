//! Feature crate `crm-feat-patients`: patients CRUD, Patient 360 read model, consents,
//! assignable staff picker, audit log reader, CRM rules admin, and staff guide routes.
//!
//! Uses runtime `sqlx::query` / `sqlx::query_as` / `sqlx::query_scalar` exclusively and enforces
//! boundary invariants L1–L5.

pub mod actions;
pub mod mappers;
pub mod router;

pub use actions::consents::{list_consents, record_consent};
pub use actions::patient_360::get_patient_360;
pub use actions::patients::{
    create_patient, get_patient, list_patients, patient_to_out, update_patient, ListPatientsFilter,
};
pub use router::{router, ListAuditLogsQuery, ListPatientsQuery};
