//! Wave 2B feature crate: CSKH tasks, contact activities, CRM segments/rules overview, and
//! clinic / doctor-home dashboard KPIs (`crm-feat-cskh`).
//!
//! 1:1 Rust port of `pema/clinic/actions/{crm_tasks,crm_overview,dashboard}.py` and
//! `pema/api/routers/{crm,dashboard}.py`.

pub mod crm_overview;
pub mod crm_tasks;
pub mod dashboard;
pub mod router;

pub use crm_overview::{list_rules, segment_patients, segments, STAGE_KEYS};
pub use crm_tasks::{
    create_activity, get_task, list_activities, list_tasks, resolve_task, ListActivitiesFilter,
    ListTasksFilter, ResolveTaskResult, CS_OWNER_ROLES, DOCTOR_ROLES, DOCTOR_TASK_RULE,
    OPEN_STATUSES,
};
pub use dashboard::{kpis, percent, range_days};
pub use router::{
    router, DashboardKpisQuery, ListActivitiesQuery, ListSegmentPatientsQuery, ListTasksQuery,
};
