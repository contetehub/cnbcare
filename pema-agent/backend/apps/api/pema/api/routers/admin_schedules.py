"""Scheduled jobs: CRUD, trial run, run history (package S implements). Port of schedule-routes.ts.

The ``patient_channel`` profile may downgrade or deny a job (``PolicyHooks.check_job``); the response
then carries the policy error code.
"""

from __future__ import annotations

from fastapi import status

from pema.api.deps import admin_router, not_implemented
from pema_contracts.admin_agent import ScheduleCreate, ScheduleUpdate
from pema_contracts.scheduler import JobRunRecord, ScheduledJob

router = admin_router("schedules", "admin-schedules")


@router.get("", response_model=list[ScheduledJob], summary="Jobs of the clinic (optionally one account)")
async def list_schedules(account_id: str | None = None) -> list[ScheduledJob]:
    not_implemented()


@router.post("", response_model=ScheduledJob, status_code=status.HTTP_201_CREATED, summary="Create a job")
async def create_schedule(body: ScheduleCreate) -> ScheduledJob:
    not_implemented()


@router.patch("/{job_id}", response_model=ScheduledJob, summary="Update, enable or disable a job")
async def update_schedule(job_id: str, body: ScheduleUpdate) -> ScheduledJob:
    not_implemented()


@router.delete("/{job_id}", status_code=status.HTTP_204_NO_CONTENT, summary="Delete a job")
async def delete_schedule(job_id: str) -> None:
    not_implemented()


@router.post("/{job_id}/run", response_model=JobRunRecord, summary="Trial run: executes, sends nothing")
async def run_schedule_trial(job_id: str) -> JobRunRecord:
    not_implemented()


@router.get("/{job_id}/runs", response_model=list[JobRunRecord], summary="Run history, newest first")
async def list_schedule_runs(job_id: str) -> list[JobRunRecord]:
    not_implemented()
