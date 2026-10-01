"""Review queue (B1 implements). A human decision always precedes a send."""

from __future__ import annotations

from uuid import UUID

from fastapi import APIRouter, Security

from pema.api.deps import ERROR_RESPONSES, IdempotencyKey, Limit, Offset, cookie_scheme, not_implemented
from pema_contracts.common import Page
from pema_contracts.review import (
    ReviewApprove,
    ReviewEscalate,
    ReviewItemOut,
    ReviewKind,
    ReviewReject,
    ReviewStatus,
)

router = APIRouter(
    tags=["review-items"],
    responses=ERROR_RESPONSES,
    dependencies=[Security(cookie_scheme)],
)


@router.get("/review-items", response_model=Page[ReviewItemOut], summary="Review queue")
async def list_review_items(
    review_status: ReviewStatus | None = None,
    kind: ReviewKind | None = None,
    requires_doctor: bool | None = None,
    patient_id: UUID | None = None,
    conversation_id: UUID | None = None,
    limit: Limit = 50,
    offset: Offset = 0,
) -> Page[ReviewItemOut]:
    not_implemented()


@router.get("/review-items/{item_id}", response_model=ReviewItemOut, summary="One review item")
async def get_review_item(item_id: UUID) -> ReviewItemOut:
    not_implemented()


@router.post(
    "/review-items/{item_id}/approve",
    response_model=ReviewItemOut,
    summary="Approve (optionally edited) and send. Clinical items need a doctor.",
)
async def approve_review_item(
    item_id: UUID,
    body: ReviewApprove,
    idempotency_key: IdempotencyKey = None,
) -> ReviewItemOut:
    not_implemented()


@router.post(
    "/review-items/{item_id}/reject",
    response_model=ReviewItemOut,
    summary="Reject the draft",
)
async def reject_review_item(item_id: UUID, body: ReviewReject) -> ReviewItemOut:
    not_implemented()


@router.post(
    "/review-items/{item_id}/escalate",
    response_model=ReviewItemOut,
    summary="Hand over to a doctor",
)
async def escalate_review_item(item_id: UUID, body: ReviewEscalate) -> ReviewItemOut:
    not_implemented()
