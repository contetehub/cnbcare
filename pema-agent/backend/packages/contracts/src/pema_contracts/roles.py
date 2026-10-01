"""Roles, actor types and permission codes.

The six roles are fixed (PLAN-AI01 section 5.5). Authorization is deny-by-default and is enforced in
``actions/`` only; FE and AI never decide access. The role-to-permission matrix is implemented by
the BE core package (B1) from ARCH-PB01; the permission *codes* below are the stable vocabulary.
"""

from __future__ import annotations

from enum import StrEnum


class Role(StrEnum):
    OWNER = "owner"
    MANAGER = "manager"
    DOCTOR = "doctor"
    CS_STAFF = "cs_staff"
    RECEPTION = "reception"
    PATIENT = "patient"


STAFF_ROLES: frozenset[Role] = frozenset(
    {Role.OWNER, Role.MANAGER, Role.DOCTOR, Role.CS_STAFF, Role.RECEPTION}
)
"""Roles that sign in to the staff dashboard (everything except the patient)."""


class ActorType(StrEnum):
    """Who performs an action. The AI worker is an ``agent`` actor, never a sixth role."""

    USER = "user"
    AGENT = "agent"
    SCHEDULER = "scheduler"
    SYSTEM = "system"


class Permission(StrEnum):
    PATIENT_READ = "patient.read"
    PATIENT_WRITE = "patient.write"
    PATIENT_READ_360 = "patient.read_360"
    CONSENT_READ = "consent.read"
    CONSENT_WRITE = "consent.write"
    APPOINTMENT_READ = "appointment.read"
    APPOINTMENT_WRITE = "appointment.write"
    APPOINTMENT_CHECK_IN = "appointment.check_in"
    SESSION_WRITE = "session.write"
    CRM_TASK_READ = "crm.task.read"
    CRM_TASK_RESOLVE = "crm.task.resolve"
    CRM_ACTIVITY_WRITE = "crm.activity.write"
    CONVERSATION_READ = "conversation.read"
    CONVERSATION_REPLY = "conversation.reply"
    REVIEW_READ = "review.read"
    REVIEW_DECIDE = "review.decide"
    REVIEW_DECIDE_CLINICAL = "review.decide_clinical"
    KB_READ = "kb.read"
    KB_MANAGE = "kb.manage"
    ADMIN_RULES = "admin.rules"
    ADMIN_CHANNELS = "admin.channels"
    ADMIN_KILL_SWITCH = "admin.kill_switch"
    ADMIN_LOGS = "admin.logs"
    AGENT_SUBMIT = "agent.submit"
    """Held by the AI worker's service token only: create review items, read minimal context."""
    CONVERSATION_INGEST = "conversation.ingest"
    """Held by the system actor of channel webhooks: store an inbound patient message."""
    AGENT_DISPATCH = "agent.dispatch"
    """Held by system/scheduler actors: build the masked job payload for the AI worker."""
