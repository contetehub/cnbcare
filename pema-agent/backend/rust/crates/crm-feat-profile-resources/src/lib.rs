//! Feature crate `crm-feat-profile-resources`: Patient 360 profile dialogs (alerts, clinical note,
//! expected return, patient app updates, templated brief, service plans & finance tab), service
//! catalog with versioned terms, follow-up protocols, clinic resources (doctors, rooms, room
//! blocks), and before/after photo studio.
//!
//! Uses runtime `sqlx::query` / `sqlx::query_as` / `sqlx::query_scalar` exclusively and enforces
//! boundary invariants L1–L5.

pub mod actions;
pub mod router;

pub use actions::patient_app::{
    approve_brief, build_brief, get_brief, list_updates, send_update,
};
pub use actions::patient_profile::{
    add_service_plan, finance_tab, get_clinical_note, normalise_alerts, parse_expected_return,
    save_alerts, save_clinical_note, save_expected_return,
};
pub use actions::protocols::{check_milestones, create_protocol, list_protocols, update_protocol};
pub use actions::resources::{
    add_block, create_room, list_resources, remove_block, shift_for, shift_minutes, update_room,
};
pub use actions::services::{
    create_service, get_service, list_services, service_out, terms_out, update_service, ServiceRow,
};
pub use actions::studio::{get_studio, VIEWS as STUDIO_VIEWS};
pub use router::{
    router, GetResourcesQuery, GetStudioQuery, ListAppUpdatesQuery, ListServicesQuery,
};
