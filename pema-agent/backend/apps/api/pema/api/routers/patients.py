"""Patients, Patient 360, consent (package B1 implements)."""

from __future__ import annotations

from typing import Annotated
from uuid import UUID

from fastapi import APIRouter, Query, Security, status

from pema.api.deps import ERROR_RESPONSES, Limit, Offset, cookie_scheme, not_implemented
from pema_contracts.common import Page
from pema_contracts.patients import (
    ConsentCreate,
    ConsentOut,
    Patient360,
    PatientCreate,
    PatientOut,
    PatientUpdate,
)

router = APIRouter(
    tags=["patients"],
    responses=ERROR_RESPONSES,
    dependencies=[Security(cookie_scheme)],
)


@router.get("/patients", response_model=Page[PatientOut], summary="Search patients")
async def list_patients(
    q: Annotated[str | None, Query(max_length=120, description="Name, phone or code.")] = None,
    doctor_id: UUID | None = None,
    cs_owner_id: UUID | None = None,
    limit: Limit = 50,
    offset: Offset = 0,
) -> Page[PatientOut]:
    not_implemented()


@router.post(
    "/patients",
    response_model=PatientOut,
    status_code=status.HTTP_201_CREATED,
    summary="Create a patient",
)
async def create_patient(body: PatientCreate) -> PatientOut:
    not_implemented()


@router.get("/patients/{patient_id}", response_model=PatientOut, summary="Patient identity record")
async def get_patient(patient_id: UUID) -> PatientOut:
    not_implemented()


@router.patch("/patients/{patient_id}", response_model=PatientOut, summary="Update a patient")
async def update_patient(patient_id: UUID, body: PatientUpdate) -> PatientOut:
    not_implemented()


@router.get(
    "/patients/{patient_id}/360",
    response_model=Patient360,
    summary="Patient 360 read model (original records stay the source of truth)",
)
async def get_patient_360(patient_id: UUID) -> Patient360:
    not_implemented()


@router.get(
    "/patients/{patient_id}/consents",
    response_model=list[ConsentOut],
    summary="Consents of a patient",
)
async def list_consents(patient_id: UUID) -> list[ConsentOut]:
    not_implemented()


@router.post(
    "/patients/{patient_id}/consents",
    response_model=ConsentOut,
    status_code=status.HTTP_201_CREATED,
    summary="Record a consent grant or revocation",
)
async def record_consent(patient_id: UUID, body: ConsentCreate) -> ConsentOut:
    not_implemented()
