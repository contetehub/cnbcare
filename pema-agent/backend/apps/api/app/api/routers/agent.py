"""Endpoints used only by the AI worker (``ai_worker/tools.py``). Service token, permission
``agent.submit``. They call the same actions as the UI; the agent has no private path."""

from __future__ import annotations

from typing import Annotated

from fastapi import APIRouter, Query, Security, status

from app.api.deps import ERROR_RESPONSES, IdempotencyKey, bearer_scheme, not_implemented
from pema_contracts.jobs import AiFlow, CareContextMinimal
from pema_contracts.review import ReviewItemCreate, ReviewItemOut

router = APIRouter(
    tags=["agent"],
    responses=ERROR_RESPONSES,
    dependencies=[Security(bearer_scheme)],
)


@router.post(
    "/agent/review-items",
    response_model=ReviewItemOut,
    status_code=status.HTTP_201_CREATED,
    summary="AI submits a draft, intake summary or triage alert (idempotent on job_id)",
)
async def create_review_item(
    body: ReviewItemCreate,
    idempotency_key: IdempotencyKey = None,
) -> ReviewItemOut:
    not_implemented()


@router.get(
    "/agent/patients/{patient_ref}/care-context",
    response_model=CareContextMinimal,
    summary="Minimal, identifier-free care context for a patient code",
)
async def get_care_context(
    patient_ref: str,
    clinic_id: Annotated[str, Query(description="Clinic uuid from the job payload.")],
    flow: AiFlow | None = None,
) -> CareContextMinimal:
    not_implemented()
