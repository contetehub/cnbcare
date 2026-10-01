"""Role to permission matrix (deny by default), derived from ARCH-PB01 "Authorization matrix".

ARCH-PB01 rows mapped to permission codes (Thu ngan is outside AI01; Quan ly = owner/manager):

* Xem identity/lich: every staff role reads patients and appointments; a doctor only for patients
  they own or are scheduled with (row scope, enforced in ``actions.access``).
* Sua lich/check-in: reception yes, doctor only their own appointments (row scope), cs_staff no.
* Ghi session: doctor only.
* Duyet AI draft: doctor only for clinical content (``review.decide_clinical``). cs_staff may decide
  template follow-ups and intake summaries (``review.decide``), and may always escalate.
* Xem/phan hoi follow-up and inbox: cs_staff and doctor (read only, scoped), plus owner/manager.
  Reception has no inbox access.
* Quan tri rule/kenh/log: owner and manager.
* patient: no staff permissions at all (own-data access arrives with patient accounts, not AI01).

The AI worker, scheduler and webhook system actor each get a tiny explicit set. Nothing is allowed
unless listed here.
"""

from __future__ import annotations

from pema_contracts.roles import ActorType, Permission, Role

P = Permission

_STAFF_ALL: frozenset[Permission] = frozenset(
    {P.PATIENT_READ, P.CONSENT_READ, P.APPOINTMENT_READ, P.REVIEW_READ}
)

ROLE_PERMISSIONS: dict[Role, frozenset[Permission]] = {
    Role.OWNER: frozenset(
        {
            P.PATIENT_READ,
            P.PATIENT_WRITE,
            P.PATIENT_READ_360,
            P.CONSENT_READ,
            P.CONSENT_WRITE,
            P.APPOINTMENT_READ,
            P.APPOINTMENT_WRITE,
            P.APPOINTMENT_CHECK_IN,
            P.CRM_TASK_READ,
            P.CRM_TASK_RESOLVE,
            P.CRM_ACTIVITY_WRITE,
            P.CONVERSATION_READ,
            P.CONVERSATION_REPLY,
            P.REVIEW_READ,
            P.REVIEW_DECIDE,
            P.KB_READ,
            P.KB_MANAGE,
            P.ADMIN_RULES,
            P.ADMIN_CHANNELS,
            P.ADMIN_KILL_SWITCH,
            P.ADMIN_LOGS,
        }
    ),
    Role.DOCTOR: frozenset(
        {
            P.PATIENT_READ,
            P.PATIENT_READ_360,
            P.CONSENT_READ,
            P.APPOINTMENT_READ,
            P.APPOINTMENT_WRITE,
            P.APPOINTMENT_CHECK_IN,
            P.SESSION_WRITE,
            P.CRM_TASK_READ,
            P.CONVERSATION_READ,
            P.REVIEW_READ,
            P.REVIEW_DECIDE,
            P.REVIEW_DECIDE_CLINICAL,
            P.KB_READ,
            P.KB_MANAGE,
        }
    ),
    Role.CS_STAFF: frozenset(
        {
            P.PATIENT_READ,
            P.PATIENT_WRITE,
            P.PATIENT_READ_360,
            P.CONSENT_READ,
            P.CONSENT_WRITE,
            P.APPOINTMENT_READ,
            P.CRM_TASK_READ,
            P.CRM_TASK_RESOLVE,
            P.CRM_ACTIVITY_WRITE,
            P.CONVERSATION_READ,
            P.CONVERSATION_REPLY,
            P.REVIEW_READ,
            P.REVIEW_DECIDE,
            P.KB_READ,
        }
    ),
    Role.RECEPTION: frozenset(
        {
            P.PATIENT_READ,
            P.PATIENT_WRITE,
            P.CONSENT_READ,
            P.CONSENT_WRITE,
            P.APPOINTMENT_READ,
            P.APPOINTMENT_WRITE,
            P.APPOINTMENT_CHECK_IN,
        }
    ),
    Role.PATIENT: frozenset(),
}
ROLE_PERMISSIONS[Role.MANAGER] = ROLE_PERMISSIONS[Role.OWNER]

NON_USER_PERMISSIONS: dict[ActorType, frozenset[Permission]] = {
    ActorType.AGENT: frozenset({P.AGENT_SUBMIT}),
    ActorType.SCHEDULER: frozenset(
        {
            P.PATIENT_READ,
            P.APPOINTMENT_READ,
            P.CONSENT_READ,
            P.CRM_TASK_READ,
            P.CONVERSATION_READ,
            P.CONVERSATION_REPLY,
            P.AGENT_DISPATCH,
        }
    ),
    ActorType.SYSTEM: frozenset(
        {P.PATIENT_READ, P.CONVERSATION_READ, P.CONVERSATION_INGEST, P.AGENT_DISPATCH}
    ),
}

AGENT_CARE_CONTEXT_PERMISSIONS: frozenset[Permission] = frozenset({P.AGENT_SUBMIT, P.PATIENT_READ_360})
"""Either permission lets a caller read the minimal care context (AI worker, or staff previewing it)."""


def permissions_for_role(role: Role) -> frozenset[Permission]:
    return ROLE_PERMISSIONS.get(role, frozenset())


def permissions_for_actor(actor_type: ActorType, role: Role | None) -> frozenset[Permission]:
    if actor_type is ActorType.USER:
        return permissions_for_role(role) if role is not None else frozenset()
    return NON_USER_PERMISSIONS.get(actor_type, frozenset())


def sorted_permissions(perms: frozenset[Permission]) -> list[Permission]:
    return sorted(perms, key=lambda p: p.value)
