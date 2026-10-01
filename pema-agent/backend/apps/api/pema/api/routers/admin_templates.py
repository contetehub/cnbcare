"""Approved message templates (package B1 implements).

Doctor approval (permission ``review.decide_clinical``) activates one.
"""

from __future__ import annotations

from uuid import UUID

from fastapi import status

from pema.api.deps import admin_router, not_implemented
from pema_contracts.crm import (
    MessageTemplateApprove,
    MessageTemplateCreate,
    MessageTemplateOut,
    MessageTemplateUpdate,
)

router = admin_router("templates", "admin-templates")


@router.get("", response_model=list[MessageTemplateOut], summary="Message templates")
async def list_templates() -> list[MessageTemplateOut]:
    not_implemented()


@router.post(
    "",
    response_model=MessageTemplateOut,
    status_code=status.HTTP_201_CREATED,
    summary="Create a draft template (inactive until a doctor approves)",
)
async def create_template(body: MessageTemplateCreate) -> MessageTemplateOut:
    not_implemented()


@router.patch("/{template_id}", response_model=MessageTemplateOut, summary="Edit (clears the approval)")
async def update_template(template_id: UUID, body: MessageTemplateUpdate) -> MessageTemplateOut:
    not_implemented()


@router.post(
    "/{template_id}/approve",
    response_model=MessageTemplateOut,
    summary="Doctor sign-off: activates the template (audited)",
)
async def approve_template(template_id: UUID, body: MessageTemplateApprove) -> MessageTemplateOut:
    not_implemented()
