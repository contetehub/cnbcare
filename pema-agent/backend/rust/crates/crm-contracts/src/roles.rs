//! Roles, actor types and permission codes.
//!
//! Mirror 1:1 of `pema_contracts.roles`.
//!
//! Boundary invariant L2 (`.claude/rules/agent-crm-boundary.md`):
//! the 6 `agent.*` permissions are held ONLY by the `agent` actor via `/api/v1/agent-gateway`,
//! never by any staff role.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

pub use crate::actions::{ActionContext, ActionSource};

/// The seven fixed roles of the Pema clinic application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Owner,
    Manager,
    Doctor,
    CsStaff,
    Reception,
    /// Reconciliation and cashier ("Đối soát & thu ngân").
    Accountant,
    Patient,
}

/// Roles that sign in to the staff dashboard (everything except `patient`).
pub const STAFF_ROLES: &[Role] = &[
    Role::Owner,
    Role::Manager,
    Role::Doctor,
    Role::CsStaff,
    Role::Reception,
    Role::Accountant,
];

impl Role {
    pub const ALL: &'static [Role] = &[
        Self::Owner,
        Self::Manager,
        Self::Doctor,
        Self::CsStaff,
        Self::Reception,
        Self::Accountant,
        Self::Patient,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Manager => "manager",
            Self::Doctor => "doctor",
            Self::CsStaff => "cs_staff",
            Self::Reception => "reception",
            Self::Accountant => "accountant",
            Self::Patient => "patient",
        }
    }

    pub const fn is_staff(self) -> bool {
        !matches!(self, Self::Patient)
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Role {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "owner" => Ok(Self::Owner),
            "manager" => Ok(Self::Manager),
            "doctor" => Ok(Self::Doctor),
            "cs_staff" => Ok(Self::CsStaff),
            "reception" => Ok(Self::Reception),
            "accountant" => Ok(Self::Accountant),
            "patient" => Ok(Self::Patient),
            other => Err(format!("unknown role: {other}")),
        }
    }
}

/// Who performs an action. The agent worker is an `agent` actor, never a staff role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorType {
    User,
    Agent,
    Scheduler,
    System,
}

impl ActorType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Agent => "agent",
            Self::Scheduler => "scheduler",
            Self::System => "system",
        }
    }
}

impl fmt::Display for ActorType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ActorType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "user" => Ok(Self::User),
            "agent" => Ok(Self::Agent),
            "scheduler" => Ok(Self::Scheduler),
            "system" => Ok(Self::System),
            other => Err(format!("unknown actor_type: {other}")),
        }
    }
}

/// Stable permission vocabulary across the clinic API, RBAC matrix, and agent gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Permission {
    #[serde(rename = "patient.read")]
    PatientRead,
    #[serde(rename = "patient.write")]
    PatientWrite,
    #[serde(rename = "patient.read_360")]
    PatientRead360,
    #[serde(rename = "consent.read")]
    ConsentRead,
    #[serde(rename = "consent.write")]
    ConsentWrite,
    #[serde(rename = "appointment.read")]
    AppointmentRead,
    #[serde(rename = "appointment.write")]
    AppointmentWrite,
    #[serde(rename = "appointment.check_in")]
    AppointmentCheckIn,
    #[serde(rename = "session.write")]
    SessionWrite,
    #[serde(rename = "session.read")]
    SessionRead,
    #[serde(rename = "media.read")]
    MediaRead,
    #[serde(rename = "media.write")]
    MediaWrite,
    #[serde(rename = "order.read")]
    OrderRead,
    #[serde(rename = "order.write")]
    OrderWrite,
    #[serde(rename = "order.approve")]
    OrderApprove,
    #[serde(rename = "finance.read")]
    FinanceRead,
    #[serde(rename = "finance.read_own")]
    FinanceReadOwn,
    #[serde(rename = "finance.write")]
    FinanceWrite,
    #[serde(rename = "finance_period.close")]
    FinancePeriodClose,
    #[serde(rename = "finance.collect")]
    FinanceCollect,
    #[serde(rename = "finance.notifications")]
    FinanceNotifications,
    #[serde(rename = "crm.task.read")]
    CrmTaskRead,
    #[serde(rename = "crm.task.resolve")]
    CrmTaskResolve,
    #[serde(rename = "crm.activity.write")]
    CrmActivityWrite,
    #[serde(rename = "kb.read")]
    KbRead,
    #[serde(rename = "kb.manage")]
    KbManage,
    #[serde(rename = "admin.rules")]
    AdminRules,
    #[serde(rename = "admin.logs")]
    AdminLogs,
    #[serde(rename = "admin.accounts")]
    AdminAccounts,
    #[serde(rename = "admin.users.read")]
    AdminUsersRead,
    #[serde(rename = "admin.users")]
    AdminUsers,
    #[serde(rename = "admin.agents")]
    AdminAgents,
    #[serde(rename = "admin.model")]
    AdminModel,
    #[serde(rename = "admin.tools")]
    AdminTools,
    #[serde(rename = "admin.schedules")]
    AdminSchedules,
    #[serde(rename = "admin.mcp")]
    AdminMcp,
    #[serde(rename = "admin.usage")]
    AdminUsage,
    #[serde(rename = "admin.policy")]
    AdminPolicy,
    // Agent gateway permissions (L2): held by the agent actor only, never by any staff role.
    #[serde(rename = "agent.slots.read")]
    AgentSlotsRead,
    #[serde(rename = "agent.contact.write")]
    AgentContactWrite,
    #[serde(rename = "agent.booking.write")]
    AgentBookingWrite,
    #[serde(rename = "agent.appointment.read")]
    AgentAppointmentRead,
    #[serde(rename = "agent.appointment.change")]
    AgentAppointmentChange,
    #[serde(rename = "agent.reminders.read")]
    AgentRemindersRead,
}

impl Permission {
    /// Every permission in the system (44 total: 38 staff + 6 agent gateway).
    pub const ALL: &'static [Permission] = &[
        Self::PatientRead,
        Self::PatientWrite,
        Self::PatientRead360,
        Self::ConsentRead,
        Self::ConsentWrite,
        Self::AppointmentRead,
        Self::AppointmentWrite,
        Self::AppointmentCheckIn,
        Self::SessionWrite,
        Self::SessionRead,
        Self::MediaRead,
        Self::MediaWrite,
        Self::OrderRead,
        Self::OrderWrite,
        Self::OrderApprove,
        Self::FinanceRead,
        Self::FinanceReadOwn,
        Self::FinanceWrite,
        Self::FinancePeriodClose,
        Self::FinanceCollect,
        Self::FinanceNotifications,
        Self::CrmTaskRead,
        Self::CrmTaskResolve,
        Self::CrmActivityWrite,
        Self::KbRead,
        Self::KbManage,
        Self::AdminRules,
        Self::AdminLogs,
        Self::AdminAccounts,
        Self::AdminUsersRead,
        Self::AdminUsers,
        Self::AdminAgents,
        Self::AdminModel,
        Self::AdminTools,
        Self::AdminSchedules,
        Self::AdminMcp,
        Self::AdminUsage,
        Self::AdminPolicy,
        Self::AgentSlotsRead,
        Self::AgentContactWrite,
        Self::AgentBookingWrite,
        Self::AgentAppointmentRead,
        Self::AgentAppointmentChange,
        Self::AgentRemindersRead,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PatientRead => "patient.read",
            Self::PatientWrite => "patient.write",
            Self::PatientRead360 => "patient.read_360",
            Self::ConsentRead => "consent.read",
            Self::ConsentWrite => "consent.write",
            Self::AppointmentRead => "appointment.read",
            Self::AppointmentWrite => "appointment.write",
            Self::AppointmentCheckIn => "appointment.check_in",
            Self::SessionWrite => "session.write",
            Self::SessionRead => "session.read",
            Self::MediaRead => "media.read",
            Self::MediaWrite => "media.write",
            Self::OrderRead => "order.read",
            Self::OrderWrite => "order.write",
            Self::OrderApprove => "order.approve",
            Self::FinanceRead => "finance.read",
            Self::FinanceReadOwn => "finance.read_own",
            Self::FinanceWrite => "finance.write",
            Self::FinancePeriodClose => "finance_period.close",
            Self::FinanceCollect => "finance.collect",
            Self::FinanceNotifications => "finance.notifications",
            Self::CrmTaskRead => "crm.task.read",
            Self::CrmTaskResolve => "crm.task.resolve",
            Self::CrmActivityWrite => "crm.activity.write",
            Self::KbRead => "kb.read",
            Self::KbManage => "kb.manage",
            Self::AdminRules => "admin.rules",
            Self::AdminLogs => "admin.logs",
            Self::AdminAccounts => "admin.accounts",
            Self::AdminUsersRead => "admin.users.read",
            Self::AdminUsers => "admin.users",
            Self::AdminAgents => "admin.agents",
            Self::AdminModel => "admin.model",
            Self::AdminTools => "admin.tools",
            Self::AdminSchedules => "admin.schedules",
            Self::AdminMcp => "admin.mcp",
            Self::AdminUsage => "admin.usage",
            Self::AdminPolicy => "admin.policy",
            Self::AgentSlotsRead => "agent.slots.read",
            Self::AgentContactWrite => "agent.contact.write",
            Self::AgentBookingWrite => "agent.booking.write",
            Self::AgentAppointmentRead => "agent.appointment.read",
            Self::AgentAppointmentChange => "agent.appointment.change",
            Self::AgentRemindersRead => "agent.reminders.read",
        }
    }

    pub const fn is_agent_gateway(self) -> bool {
        matches!(
            self,
            Self::AgentSlotsRead
                | Self::AgentContactWrite
                | Self::AgentBookingWrite
                | Self::AgentAppointmentRead
                | Self::AgentAppointmentChange
                | Self::AgentRemindersRead
        )
    }
}

impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Permission {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "patient.read" => Ok(Self::PatientRead),
            "patient.write" => Ok(Self::PatientWrite),
            "patient.read_360" => Ok(Self::PatientRead360),
            "consent.read" => Ok(Self::ConsentRead),
            "consent.write" => Ok(Self::ConsentWrite),
            "appointment.read" => Ok(Self::AppointmentRead),
            "appointment.write" => Ok(Self::AppointmentWrite),
            "appointment.check_in" => Ok(Self::AppointmentCheckIn),
            "session.write" => Ok(Self::SessionWrite),
            "session.read" => Ok(Self::SessionRead),
            "media.read" => Ok(Self::MediaRead),
            "media.write" => Ok(Self::MediaWrite),
            "order.read" => Ok(Self::OrderRead),
            "order.write" => Ok(Self::OrderWrite),
            "order.approve" => Ok(Self::OrderApprove),
            "finance.read" => Ok(Self::FinanceRead),
            "finance.read_own" => Ok(Self::FinanceReadOwn),
            "finance.write" => Ok(Self::FinanceWrite),
            "finance_period.close" => Ok(Self::FinancePeriodClose),
            "finance.collect" => Ok(Self::FinanceCollect),
            "finance.notifications" => Ok(Self::FinanceNotifications),
            "crm.task.read" => Ok(Self::CrmTaskRead),
            "crm.task.resolve" => Ok(Self::CrmTaskResolve),
            "crm.activity.write" => Ok(Self::CrmActivityWrite),
            "kb.read" => Ok(Self::KbRead),
            "kb.manage" => Ok(Self::KbManage),
            "admin.rules" => Ok(Self::AdminRules),
            "admin.logs" => Ok(Self::AdminLogs),
            "admin.accounts" => Ok(Self::AdminAccounts),
            "admin.users.read" => Ok(Self::AdminUsersRead),
            "admin.users" => Ok(Self::AdminUsers),
            "admin.agents" => Ok(Self::AdminAgents),
            "admin.model" => Ok(Self::AdminModel),
            "admin.tools" => Ok(Self::AdminTools),
            "admin.schedules" => Ok(Self::AdminSchedules),
            "admin.mcp" => Ok(Self::AdminMcp),
            "admin.usage" => Ok(Self::AdminUsage),
            "admin.policy" => Ok(Self::AdminPolicy),
            "agent.slots.read" => Ok(Self::AgentSlotsRead),
            "agent.contact.write" => Ok(Self::AgentContactWrite),
            "agent.booking.write" => Ok(Self::AgentBookingWrite),
            "agent.appointment.read" => Ok(Self::AgentAppointmentRead),
            "agent.appointment.change" => Ok(Self::AgentAppointmentChange),
            "agent.reminders.read" => Ok(Self::AgentRemindersRead),
            other => Err(format!("unknown permission: {other}")),
        }
    }
}
