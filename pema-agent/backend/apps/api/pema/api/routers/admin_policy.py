"""Policy profiles and the zalo_uid <-> patient identity link (package P implements)."""

from __future__ import annotations

from pema.api.deps import admin_router, not_implemented
from pema_contracts.admin_agent import AccountOut, AccountPolicyUpdate, IdentityConfirm, PolicyProfilesOut
from pema_contracts.clinic_actions import IdentityLink

router = admin_router("policy", "admin-policy")


@router.get(
    "/profiles", response_model=PolicyProfilesOut, summary="staff_assistant and patient_channel as data"
)
async def list_policy_profiles() -> PolicyProfilesOut:
    not_implemented()


@router.put(
    "/accounts/{account_id}",
    response_model=AccountOut,
    summary="Assign a policy profile to an account (audited)",
)
async def set_account_policy(account_id: str, body: AccountPolicyUpdate) -> AccountOut:
    not_implemented()


@router.get(
    "/identity/pending",
    response_model=list[IdentityLink],
    summary="Candidate zalo_uid links waiting for staff confirmation",
)
async def list_pending_identity_links() -> list[IdentityLink]:
    not_implemented()


@router.post(
    "/identity/confirm",
    response_model=IdentityLink,
    summary="Confirm or reject a zalo_uid <-> patient link (audited)",
)
async def confirm_identity_link(body: IdentityConfirm) -> IdentityLink:
    not_implemented()
