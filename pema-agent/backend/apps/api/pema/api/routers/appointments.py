"""Appointments (package B1 implements). Conflict checks are server-side."""

from __future__ import annotations

from uuid import UUID

from fastapi import APIRouter, Security, status

from pema.api.deps import ERROR_RESPONSES, Limit, Offset, cookie_scheme, not_implemented
from pema_contracts.appointments import (
    AppointmentCreate,
    AppointmentOut,
    AppointmentStatus,
    AppointmentTransition,
    AppointmentUpdate,
)
from pema_contracts.common import Page, VnDatetime

router = APIRouter(
    tags=["appointments"],
    responses=ERROR_RESPONSES,
    dependencies=[Security(cookie_scheme)],
)


@router.get("/appointments", response_model=Page[AppointmentOut], summary="List appointments")
async def list_appointments(
    starts_from: VnDatetime | None = None,
    starts_to: VnDatetime | None = None,
    patient_id: UUID | None = None,
    doctor_id: UUID | None = None,
    appointment_status: AppointmentStatus | None = None,
    limit: Limit = 50,
    offset: Offset = 0,
) -> Page[AppointmentOut]:
    not_implemented()


@router.post(
    "/appointments",
    response_model=AppointmentOut,
    status_code=status.HTTP_201_CREATED,
    summary="Book an appointment (validated; optional CRM task link)",
)
async def create_appointment(body: AppointmentCreate) -> AppointmentOut:
    not_implemented()


@router.get("/appointments/{appointment_id}", response_model=AppointmentOut, summary="One appointment")
async def get_appointment(appointment_id: UUID) -> AppointmentOut:
    not_implemented()


@router.patch(
    "/appointments/{appointment_id}",
    response_model=AppointmentOut,
    summary="Reschedule or edit (optimistic lock on version)",
)
async def update_appointment(appointment_id: UUID, body: AppointmentUpdate) -> AppointmentOut:
    not_implemented()


@router.post(
    "/appointments/{appointment_id}/check-in",
    response_model=AppointmentOut,
    summary="Patient arrived",
)
async def check_in_appointment(appointment_id: UUID, body: AppointmentTransition) -> AppointmentOut:
    not_implemented()


@router.post(
    "/appointments/{appointment_id}/start",
    response_model=AppointmentOut,
    summary="Treatment started (arrived to in_progress)",
)
async def start_appointment(appointment_id: UUID, body: AppointmentTransition) -> AppointmentOut:
    not_implemented()


@router.post(
    "/appointments/{appointment_id}/complete",
    response_model=AppointmentOut,
    summary="Treatment finished (in_progress to completed)",
)
async def complete_appointment(appointment_id: UUID, body: AppointmentTransition) -> AppointmentOut:
    not_implemented()


@router.post(
    "/appointments/{appointment_id}/cancel",
    response_model=AppointmentOut,
    summary="Cancel with a reason",
)
async def cancel_appointment(appointment_id: UUID, body: AppointmentTransition) -> AppointmentOut:
    not_implemented()


@router.post(
    "/appointments/{appointment_id}/miss",
    response_model=AppointmentOut,
    summary="Mark as no-show",
)
async def miss_appointment(appointment_id: UUID, body: AppointmentTransition) -> AppointmentOut:
    not_implemented()
