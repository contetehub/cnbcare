//! Role-to-permission matrix and deny-by-default authorization helpers.
//!
//! Mirror 1:1 of `pema.clinic.rbac.matrix` and `pema.clinic.rbac.authorize`.
//! Enforces boundary invariant L2: the 6 `agent.*` permissions belong ONLY to [`AGENT_PERMISSIONS`]
//! and never to any staff role.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use serde_json::json;

use crate::common::JsonObject;
use crate::errors::{DomainError, ErrorCode};
pub use crate::roles::{ActionContext, ActionSource, ActorType, Permission, Role, STAFF_ROLES};

/// Standard Vietnamese forbidden message returned on RBAC denial.
pub const FORBIDDEN_MESSAGE: &str = "Bạn không có quyền thực hiện thao tác này.";

/// The 6 agent gateway permissions. Held ONLY by the `agent` actor, never by any staff role (L2).
pub const AGENT_PERMISSIONS: &[Permission] = &[
    Permission::AgentSlotsRead,
    Permission::AgentContactWrite,
    Permission::AgentBookingWrite,
    Permission::AgentAppointmentRead,
    Permission::AgentAppointmentChange,
    Permission::AgentRemindersRead,
];

/// Every staff permission (all permissions except [`AGENT_PERMISSIONS`]).
pub const OWNER_PERMISSIONS: &[Permission] = &[
    Permission::PatientRead,
    Permission::PatientWrite,
    Permission::PatientRead360,
    Permission::ConsentRead,
    Permission::ConsentWrite,
    Permission::AppointmentRead,
    Permission::AppointmentWrite,
    Permission::AppointmentCheckIn,
    Permission::SessionWrite,
    Permission::SessionRead,
    Permission::MediaRead,
    Permission::MediaWrite,
    Permission::OrderRead,
    Permission::OrderWrite,
    Permission::OrderApprove,
    Permission::FinanceRead,
    Permission::FinanceReadOwn,
    Permission::FinanceWrite,
    Permission::FinancePeriodClose,
    Permission::FinanceCollect,
    Permission::FinanceNotifications,
    Permission::CrmTaskRead,
    Permission::CrmTaskResolve,
    Permission::CrmActivityWrite,
    Permission::KbRead,
    Permission::KbManage,
    Permission::AdminRules,
    Permission::AdminLogs,
    Permission::AdminAccounts,
    Permission::AdminUsersRead,
    Permission::AdminUsers,
    Permission::AdminAgents,
    Permission::AdminModel,
    Permission::AdminTools,
    Permission::AdminSchedules,
    Permission::AdminMcp,
    Permission::AdminUsage,
    Permission::AdminPolicy,
];

pub const MANAGER_PERMISSIONS: &[Permission] = &[
    Permission::PatientRead,
    Permission::PatientWrite,
    Permission::PatientRead360,
    Permission::ConsentRead,
    Permission::ConsentWrite,
    Permission::AppointmentRead,
    Permission::AppointmentWrite,
    Permission::AppointmentCheckIn,
    Permission::OrderRead,
    Permission::OrderWrite,
    Permission::FinanceRead,
    Permission::FinanceWrite,
    Permission::FinancePeriodClose,
    Permission::FinanceCollect,
    Permission::CrmTaskRead,
    Permission::CrmTaskResolve,
    Permission::CrmActivityWrite,
    Permission::KbRead,
    Permission::KbManage,
    Permission::AdminRules,
    Permission::AdminLogs,
    Permission::AdminAccounts,
    Permission::AdminUsersRead,
    Permission::AdminAgents,
    Permission::AdminModel,
    Permission::AdminTools,
    Permission::AdminSchedules,
    Permission::AdminMcp,
    Permission::AdminUsage,
    Permission::AdminPolicy,
];

pub const DOCTOR_PERMISSIONS: &[Permission] = &[
    Permission::PatientRead,
    Permission::PatientRead360,
    Permission::ConsentRead,
    Permission::ConsentWrite,
    Permission::AppointmentRead,
    Permission::AppointmentWrite,
    Permission::AppointmentCheckIn,
    Permission::SessionWrite,
    Permission::SessionRead,
    Permission::MediaRead,
    Permission::MediaWrite,
    Permission::OrderRead,
    Permission::OrderWrite,
    Permission::OrderApprove,
    Permission::FinanceReadOwn,
    Permission::CrmTaskRead,
    Permission::CrmTaskResolve,
    Permission::CrmActivityWrite,
    Permission::KbRead,
    Permission::KbManage,
];

pub const CS_STAFF_PERMISSIONS: &[Permission] = &[
    Permission::PatientRead,
    Permission::PatientWrite,
    Permission::PatientRead360,
    Permission::ConsentRead,
    Permission::ConsentWrite,
    Permission::AppointmentRead,
    Permission::SessionRead,
    Permission::MediaRead,
    Permission::MediaWrite,
    Permission::CrmTaskRead,
    Permission::CrmTaskResolve,
    Permission::CrmActivityWrite,
    Permission::KbRead,
];

pub const RECEPTION_PERMISSIONS: &[Permission] = &[
    Permission::PatientRead,
    Permission::PatientWrite,
    Permission::ConsentRead,
    Permission::ConsentWrite,
    Permission::AppointmentRead,
    Permission::AppointmentWrite,
    Permission::AppointmentCheckIn,
    Permission::OrderRead,
    Permission::OrderWrite,
    Permission::FinanceCollect,
    Permission::KbRead,
];

pub const ACCOUNTANT_PERMISSIONS: &[Permission] = &[
    Permission::PatientRead,
    Permission::ConsentRead,
    Permission::OrderRead,
    Permission::OrderWrite,
    Permission::FinanceRead,
    Permission::FinanceWrite,
    Permission::FinancePeriodClose,
    Permission::FinanceCollect,
    Permission::KbRead,
];

/// Deny by default until patient-app linkage exists.
pub const PATIENT_PERMISSIONS: &[Permission] = &[];

/// Scheduler and CRM rule engine read-only context ceiling.
pub const SCHEDULER_PERMISSIONS: &[Permission] = &[
    Permission::PatientRead,
    Permission::ConsentRead,
    Permission::AppointmentRead,
    Permission::CrmTaskRead,
];

/// Roles that act as clinicians (the owner is a doctor in the demo).
pub const CLINICAL_ROLES: &[Role] = &[Role::Owner, Role::Doctor];

/// Staff roles that hold `crm.task.resolve` and can be assigned a task or a patient's "Phụ trách".
pub const ASSIGNABLE_ROLES: &[Role] = &[
    Role::Owner,
    Role::Manager,
    Role::Doctor,
    Role::CsStaff,
];

/// Static role-to-permission lookup map matching `matrix.ROLE_PERMISSIONS`.
pub static ROLE_PERMISSIONS: LazyLock<HashMap<Role, HashSet<Permission>>> = LazyLock::new(|| {
    let mut map = HashMap::with_capacity(7);
    map.insert(Role::Owner, OWNER_PERMISSIONS.iter().copied().collect());
    map.insert(Role::Manager, MANAGER_PERMISSIONS.iter().copied().collect());
    map.insert(Role::Doctor, DOCTOR_PERMISSIONS.iter().copied().collect());
    map.insert(Role::CsStaff, CS_STAFF_PERMISSIONS.iter().copied().collect());
    map.insert(Role::Reception, RECEPTION_PERMISSIONS.iter().copied().collect());
    map.insert(
        Role::Accountant,
        ACCOUNTANT_PERMISSIONS.iter().copied().collect(),
    );
    map.insert(Role::Patient, PATIENT_PERMISSIONS.iter().copied().collect());
    map
});

/// Permission slice for a single [`Role`].
pub const fn role_permissions(role: Role) -> &'static [Permission] {
    match role {
        Role::Owner => OWNER_PERMISSIONS,
        Role::Manager => MANAGER_PERMISSIONS,
        Role::Doctor => DOCTOR_PERMISSIONS,
        Role::CsStaff => CS_STAFF_PERMISSIONS,
        Role::Reception => RECEPTION_PERMISSIONS,
        Role::Accountant => ACCOUNTANT_PERMISSIONS,
        Role::Patient => PATIENT_PERMISSIONS,
    }
}

/// Permission ceiling of an actor. `system` (seeding, migrations) may do everything.
pub const fn permissions_for(actor_type: ActorType, role: Option<Role>) -> &'static [Permission] {
    match actor_type {
        ActorType::User => match role {
            Some(r) => role_permissions(r),
            None => &[],
        },
        ActorType::Agent => AGENT_PERMISSIONS,
        ActorType::Scheduler => SCHEDULER_PERMISSIONS,
        ActorType::System => Permission::ALL,
    }
}

/// Whether the caller in `ctx` holds `permission`.
pub fn has_permission(ctx: &ActionContext, permission: Permission) -> bool {
    permissions_for(ctx.actor_type, ctx.actor_role).contains(&permission)
}

/// Require a single permission, returning `DomainError(ErrorCode::Forbidden)` on denial.
pub fn require(ctx: &ActionContext, permission: Permission) -> Result<(), DomainError> {
    if !has_permission(ctx, permission) {
        let mut details = JsonObject::new();
        details.insert("permission".to_string(), json!(permission.as_str()));
        return Err(DomainError::with_details(
            ErrorCode::Forbidden,
            FORBIDDEN_MESSAGE,
            details,
        ));
    }
    Ok(())
}

/// Require at least one of the listed permissions, returning `DomainError(ErrorCode::Forbidden)` on denial.
pub fn require_any(ctx: &ActionContext, permissions: &[Permission]) -> Result<(), DomainError> {
    if !permissions.iter().any(|&p| has_permission(ctx, p)) {
        let mut details = JsonObject::new();
        let wanted: Vec<&'static str> = permissions.iter().map(|p| p.as_str()).collect();
        details.insert("permission".to_string(), json!(wanted));
        return Err(DomainError::with_details(
            ErrorCode::Forbidden,
            FORBIDDEN_MESSAGE,
            details,
        ));
    }
    Ok(())
}

/// Whether the caller is a `user` actor holding one of `roles`.
pub fn is_role(ctx: &ActionContext, roles: &[Role]) -> bool {
    ctx.actor_type == ActorType::User
        && ctx.actor_role.is_some_and(|role| roles.contains(&role))
}

/// Owner and doctor may see and decide clinical review items. Everything else is non-clinical.
pub fn is_clinical(ctx: &ActionContext) -> bool {
    is_role(ctx, CLINICAL_ROLES)
}

/// A doctor only opens records they own or are scheduled for (ARCH-PB01, CRM01).
pub fn is_doctor_scoped(ctx: &ActionContext) -> bool {
    is_role(ctx, &[Role::Doctor])
}
