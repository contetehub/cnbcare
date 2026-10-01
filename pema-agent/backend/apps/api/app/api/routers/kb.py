"""Knowledge-base proxy to the AI service (B1 route + D service implement). The BE checks
permission and clinic, then forwards; documents live in schema ``ai.*``."""

from __future__ import annotations

from typing import Annotated
from uuid import UUID

from fastapi import APIRouter, File, Form, Security, UploadFile, status

from app.api.deps import ERROR_RESPONSES, cookie_scheme, not_implemented
from pema_contracts.kb import (
    KbDocumentOut,
    KbDocumentUpdate,
    KbSearchRequest,
    KbSearchResponse,
)

router = APIRouter(
    tags=["kb"],
    responses=ERROR_RESPONSES,
    dependencies=[Security(cookie_scheme)],
)


@router.get("/kb/documents", response_model=list[KbDocumentOut], summary="Knowledge documents")
async def list_kb_documents() -> list[KbDocumentOut]:
    not_implemented()


@router.post(
    "/kb/documents",
    response_model=KbDocumentOut,
    status_code=status.HTTP_202_ACCEPTED,
    summary="Upload md/docx/pdf; indexing runs asynchronously",
)
async def upload_kb_document(
    file: Annotated[UploadFile, File(description="Markdown, DOCX or PDF.")],
    title: Annotated[str | None, Form(max_length=200)] = None,
) -> KbDocumentOut:
    not_implemented()


@router.patch("/kb/documents/{document_id}", response_model=KbDocumentOut, summary="Rename or sign off")
async def update_kb_document(document_id: UUID, body: KbDocumentUpdate) -> KbDocumentOut:
    not_implemented()


@router.delete(
    "/kb/documents/{document_id}",
    status_code=status.HTTP_204_NO_CONTENT,
    summary="Delete a document and its chunks",
)
async def delete_kb_document(document_id: UUID) -> None:
    not_implemented()


@router.post("/kb/search", response_model=KbSearchResponse, summary="Hybrid search (staff preview)")
async def search_kb(body: KbSearchRequest) -> KbSearchResponse:
    not_implemented()
