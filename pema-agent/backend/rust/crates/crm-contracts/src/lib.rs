//! Shared contracts, errors, RBAC matrix, settings, and wire DTOs of the Pema CRM backend.
//!
//! 1:1 Rust port of `pema_contracts`, `pema.config.env`, and `pema.clinic.rbac`.

pub mod actions;
pub mod admin;
pub mod agent_gateway;
pub mod appointments;
pub mod auth;
pub mod catalog;
pub mod common;
pub mod crm;
pub mod dashboard;
pub mod errors;
pub mod finance;
pub mod guide;
pub mod installation;
pub mod knowledge;
pub mod live;
pub mod orders;
pub mod patient_care;
pub mod patient_profile;
pub mod patients;
pub mod rbac;
pub mod roles;
pub mod settings;

pub use crate::actions::{ActionContext, ActionResult, ActionSource, AuditRecord};
pub use crate::common::{
    now_vn, parse_vn_datetime, to_vn, today_vn, HealthResponse, JsonObject, Page, VnDatetime,
    VN_CHRONO_TZ, VN_OFFSET_SECONDS, VN_TZ,
};
pub use crate::errors::{DomainError, DomainResult, ErrorBody, ErrorCode, ErrorResponse};
pub use crate::live::{LiveEvent, LiveEventType, LivePublisher, NoopLivePublisher};
pub use crate::rbac::{
    has_permission, is_clinical, is_doctor_scoped, is_role, permissions_for, require, require_any,
    role_permissions, ACCOUNTANT_PERMISSIONS, AGENT_PERMISSIONS, ASSIGNABLE_ROLES, CLINICAL_ROLES,
    CS_STAFF_PERMISSIONS, DOCTOR_PERMISSIONS, FORBIDDEN_MESSAGE, MANAGER_PERMISSIONS,
    OWNER_PERMISSIONS, PATIENT_PERMISSIONS, RECEPTION_PERMISSIONS, ROLE_PERMISSIONS,
    SCHEDULER_PERMISSIONS,
};
pub use crate::roles::{ActorType, Permission, Role, STAFF_ROLES};
pub use crate::settings::{normalize_postgres_url, Settings, SettingsError};
