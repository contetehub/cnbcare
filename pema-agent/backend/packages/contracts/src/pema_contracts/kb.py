"""Knowledge-base DTOs. The BE proxies ``/kb/*`` to the AI service (schema ``ai.*``). KB content is
clinic procedure/FAQ text written by the clinic; it never contains patient data."""

from __future__ import annotations

from enum import StrEnum
from uuid import UUID

from pydantic import Field

from pema_contracts.common import ApiModel, VnDatetime


class KbDocumentStatus(StrEnum):
    PENDING = "pending"
    INDEXING = "indexing"
    READY = "ready"
    FAILED = "failed"


class KbDocumentOut(ApiModel):
    id: UUID
    title: str
    filename: str
    mime_type: str
    status: KbDocumentStatus
    chunk_count: int = 0
    version: int = 1
    approved_by_clinical_owner: bool = Field(
        default=False, description="Doctor sign-off flag; unapproved documents are excluded from RAG."
    )
    created_at: VnDatetime
    updated_at: VnDatetime


class KbDocumentUpdate(ApiModel):
    title: str | None = Field(default=None, min_length=1, max_length=200)
    approved_by_clinical_owner: bool | None = None


class KbSearchRequest(ApiModel):
    query: str = Field(min_length=1, max_length=1000)
    top_k: int = Field(default=5, ge=1, le=20)


class KbSearchHit(ApiModel):
    chunk_id: UUID
    document_id: UUID
    title: str
    snippet: str = Field(max_length=500)
    score: float


class KbSearchResponse(ApiModel):
    hits: list[KbSearchHit]
