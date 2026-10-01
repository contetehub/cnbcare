"""Review queue DTOs (table ``clinic.review_item``).

Everything the agent produces lands here first. A human approves, edits or rejects; only then does
the BE send. Red-flag items carry ``requires_doctor=True`` and are never auto-resolved.
"""

from __future__ import annotations

from enum import StrEnum
from typing import Any
from uuid import UUID

from pydantic import Field

from pema_contracts.common import ApiModel, VnDatetime
from pema_contracts.jobs import AiFlow


class ReviewKind(StrEnum):
    REPLY_DRAFT = "reply_draft"
    """Answer to a patient message (triage flow)."""
    FOLLOWUP_DRAFT = "followup_draft"
    """Post-treatment message from a template (followup flow)."""
    INTAKE_SUMMARY = "intake_summary"
    """Structured intake answers (intake flow)."""
    TRIAGE_ALERT = "triage_alert"
    """Danger sign detected before any LLM call; goes straight to a doctor."""


class ReviewStatus(StrEnum):
    PENDING = "pending"
    APPROVED = "approved"
    """Approved as-is or after edit; the send is queued or done."""
    REJECTED = "rejected"
    ESCALATED = "escalated"
    EXPIRED = "expired"


class RiskLevel(StrEnum):
    NORMAL = "normal"
    ATTENTION = "attention"
    RED_FLAG = "red_flag"


class SourceCitation(ApiModel):
    """A knowledge-base passage the draft relies on. AI drafts must carry at least one."""

    document_id: UUID
    chunk_id: UUID
    title: str
    snippet: str = Field(max_length=500)
    score: float | None = None


class ReviewItemOut(ApiModel):
    id: UUID
    kind: ReviewKind
    status: ReviewStatus
    flow: AiFlow | None
    conversation_id: UUID | None
    patient_id: UUID | None
    patient_code: str | None
    draft_text: str | None
    final_text: str | None = None
    payload: dict[str, Any] | None = Field(
        default=None, description="Structured data, e.g. intake answers keyed by IntakeField."
    )
    sources: list[SourceCitation] = Field(default_factory=list[SourceCitation])
    risk_level: RiskLevel
    red_flags: list[str] = Field(default_factory=list[str])
    classification: str | None = None
    requires_doctor: bool
    job_id: UUID | None = None
    model: str | None = None
    prompt_version: str | None = None
    created_at: VnDatetime
    decided_at: VnDatetime | None = None
    decided_by: UUID | None = None
    decision_note: str | None = None
    version: int


class ReviewItemCreate(ApiModel):
    """Posted by the AI worker (service token) through ``POST /agent/review-items``.

    ``job_id`` is the idempotency key: a second post for the same job returns the first item.
    """

    job_id: UUID
    clinic_id: UUID
    patient_ref: str
    conversation_ref: str
    flow: AiFlow
    kind: ReviewKind
    draft_text: str | None = Field(default=None, max_length=4000)
    payload: dict[str, Any] | None = None
    sources: list[SourceCitation] = Field(default_factory=list[SourceCitation])
    risk_level: RiskLevel = RiskLevel.NORMAL
    red_flags: list[str] = Field(default_factory=list[str])
    classification: str | None = None
    model: str | None = None
    prompt_version: str | None = None


class ReviewApprove(ApiModel):
    version: int
    final_text: str | None = Field(
        default=None,
        max_length=2000,
        description="Edited text; when omitted the draft is sent unchanged.",
    )
    note: str | None = Field(default=None, max_length=1000)
    send: bool = Field(default=True, description="False approves the content without sending it.")


class ReviewReject(ApiModel):
    version: int
    reason: str = Field(min_length=1, max_length=1000)


class ReviewEscalate(ApiModel):
    version: int
    note: str | None = Field(default=None, max_length=1000)


class AgentEscalationCreate(ApiModel):
    """Posted by the AI worker through ``POST /agent/escalations`` when it must hand a conversation
    to a doctor without a draft (red flag, or no knowledge-base source to answer from)."""

    job_id: UUID
    clinic_id: UUID
    patient_ref: str
    conversation_ref: str
    reason: str = Field(min_length=1, max_length=1000, description="Masked summary for the doctor.")
    red_flags: list[str] = Field(default_factory=list[str])
    classification: str | None = None
    model: str | None = None
    prompt_version: str | None = None


class ConversationEscalate(ApiModel):
    """Staff hands a conversation to a doctor (``POST /conversations/{id}/escalate``)."""

    reason: str = Field(min_length=1, max_length=1000)
    red_flags: list[str] = Field(default_factory=list[str])
