"""Job payload BE -> AI (PLAN-AI01 section 5.4) and the agent-facing result DTOs.

The payload is already PII-masked by the BE: it carries a pseudonymous ``patient_ref`` (patient
code), never a name, phone, address or national id, and ``masked_text`` has those replaced by
placeholders. The AI worker masks again before any LLM call (defence in depth) and has no database
grant on ``clinic.*``.
"""

from __future__ import annotations

from enum import StrEnum
from typing import Literal
from uuid import UUID

from pydantic import Field

from pema_contracts.common import ApiModel, VnDatetime


class AiFlow(StrEnum):
    INTAKE = "intake"
    FOLLOWUP = "followup"
    TRIAGE = "triage"


class IntakeField(StrEnum):
    """The seven intake fields asked with sample questions. Wording is a placeholder until the
    clinic doctor signs off (open item); the field set is stable for the contract."""

    CHIEF_COMPLAINT = "chief_complaint"
    ONSET_DURATION = "onset_duration"
    AFFECTED_AREA = "affected_area"
    PREVIOUS_TREATMENTS = "previous_treatments"
    ALLERGIES = "allergies"
    CURRENT_MEDICATIONS = "current_medications"
    PATIENT_GOAL = "patient_goal"


class FollowupMilestone(StrEnum):
    """Post-treatment milestones that drive the followup flow (CRM rules d1, d3, d7)."""

    D1 = "d1"
    D3 = "d3"
    D7 = "d7"


class MaskedTurn(ApiModel):
    role: Literal["patient", "staff", "agent"]
    masked_text: str = Field(max_length=2000)
    at: VnDatetime


class CareContextMinimal(ApiModel):
    """The least context the AI needs. No identifiers, no clinical free text."""

    lifecycle_stage: Literal["new", "returning", "treating", "dormant", "reactivated"] | None = None
    days_since_last_visit: int | None = None
    last_protocol_id: str | None = Field(default=None, description="E.g. 'laser-co2' (a code, not text).")
    days_since_last_session: int | None = None
    remaining_sessions: int | None = None
    days_to_next_appointment: int | None = None
    followup_milestone: FollowupMilestone | None = None
    marketing_opt_out: bool = False
    intake_missing_fields: list[IntakeField] = Field(default_factory=list[IntakeField])
    recent_turns: list[MaskedTurn] = Field(default_factory=list[MaskedTurn], max_length=10)
    language: Literal["vi"] = "vi"


class AiJobPayload(ApiModel):
    """Message put on the Redis queue by the BE for the AI worker."""

    job_id: UUID
    clinic_id: UUID
    patient_ref: str = Field(description="Patient code (pseudonym) such as 'P025'. Never a name or phone.")
    conversation_ref: str = Field(description="BE conversation id as string.")
    masked_text: str = Field(max_length=2000)
    care_context_minimal: CareContextMinimal
    flow: AiFlow
    deadline: VnDatetime = Field(
        description="After this instant the result is useless; the worker drops the job as expired."
    )
    masking_version: str = Field(default="v1", description="Version of the BE masking rules applied.")
    trigger_message_id: UUID | None = Field(default=None, description="Inbound message that started it.")
    crm_task_id: UUID | None = Field(default=None, description="CRM task that started a followup.")
    enqueued_at: VnDatetime | None = None
    request_id: str | None = Field(default=None, description="Correlation id for logs (no PII).")
