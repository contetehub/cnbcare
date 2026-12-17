//! Feature crate `crm-feat-care`: treatment plans, treatment sessions, consultation notes,
//! and clinical photos (upload intent, signed binary upload, confirm, list, audited download).
//!
//! Uses runtime `sqlx::query` / `sqlx::query_as` / `sqlx::query_scalar` exclusively and enforces
//! boundary invariants L1–L5.

pub mod actions;
pub mod mappers;
pub mod router;

pub use actions::consult_notes::{approve_note, compose_draft, create_draft, list_notes};
pub use actions::media::{confirm_upload, list_media, read_content, store_content, upload_intent};
pub use actions::plans::{add_service_plan, create_plan, finance_tab, list_plans, update_plan};
pub use actions::sessions::{
    complete_session, create_session, list_sessions, missing_photo_task_key, review_session,
};
pub use mappers::{
    media_out, note_out, plan_money_visible, plan_out, session_detail_out, session_out,
    ConsultNoteRow, MediaRow, TreatmentPlanRow, TreatmentSessionRow,
};
pub use router::{router, ListMediaQuery, UploadMediaContentQuery};
