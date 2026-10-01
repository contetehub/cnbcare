"""CRM tasks and activities (B1 routes + B2 rules/scheduler implement)."""

from __future__ import annotations

from datetime import date
from uuid import UUID

from fastapi import APIRouter, Security, status

from pema.api.deps import ERROR_RESPONSES, IdempotencyKey, Limit, Offset, cookie_scheme, not_implemented
from pema_contracts.common import Page
from pema_contracts.crm import (
    CrmActivityCreate,
    CrmActivityOut,
    CrmTaskOut,
    CrmTaskResolve,
    RuleKey,
    TaskStatus,
)

router = APIRouter(
    tags=["crm"],
    responses=ERROR_RESPONSES,
    dependencies=[Security(cookie_scheme)],
)


@router.get(
    "/crm/tasks",
    response_model=Page[CrmTaskOut],
    summary="Task queue ('Viec hom nay' = due_by today, status open)",
)
async def list_tasks(
    task_status: TaskStatus | None = None,
    rule_key: RuleKey | None = None,
    owner_user_id: UUID | None = None,
    patient_id: UUID | None = None,
    due_by: date | None = None,
    limit: Limit = 50,
    offset: Offset = 0,
) -> Page[CrmTaskOut]:
    not_implemented()


@router.get("/crm/tasks/{task_id}", response_model=CrmTaskOut, summary="One task")
async def get_task(task_id: UUID) -> CrmTaskOut:
    not_implemented()


@router.post(
    "/crm/tasks/{task_id}/resolve",
    response_model=CrmTaskOut,
    summary="Log a contact attempt and close or reschedule the task",
)
async def resolve_task(
    task_id: UUID,
    body: CrmTaskResolve,
    idempotency_key: IdempotencyKey = None,
) -> CrmTaskOut:
    not_implemented()


@router.get("/crm/activities", response_model=Page[CrmActivityOut], summary="Contact log")
async def list_activities(
    patient_id: UUID | None = None,
    task_id: UUID | None = None,
    limit: Limit = 50,
    offset: Offset = 0,
) -> Page[CrmActivityOut]:
    not_implemented()


@router.post(
    "/crm/activities",
    response_model=CrmActivityOut,
    status_code=status.HTTP_201_CREATED,
    summary="Add an internal note or contact log",
)
async def create_activity(body: CrmActivityCreate) -> CrmActivityOut:
    not_implemented()
