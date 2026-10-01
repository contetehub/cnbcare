"""Inbox: conversations, messages, channel webhooks (B1 routes + C1/C2 webhook adapters implement)."""

from __future__ import annotations

from uuid import UUID

from fastapi import APIRouter, Security, status

from pema.api.deps import ERROR_RESPONSES, IdempotencyKey, Limit, Offset, cookie_scheme, not_implemented
from pema_contracts.common import Page
from pema_contracts.conversations import (
    ConversationOut,
    ConversationStatus,
    ConversationSummary,
    ConversationUpdate,
    MessageCreate,
    MessageOut,
)

router = APIRouter(tags=["conversations"], responses=ERROR_RESPONSES)
staff = [Security(cookie_scheme)]


@router.get(
    "/conversations",
    response_model=Page[ConversationSummary],
    dependencies=staff,
    summary="Inbox list",
)
async def list_conversations(
    conversation_status: ConversationStatus | None = None,
    assigned_user_id: UUID | None = None,
    patient_id: UUID | None = None,
    has_pending_review: bool | None = None,
    q: str | None = None,
    limit: Limit = 50,
    offset: Offset = 0,
) -> Page[ConversationSummary]:
    not_implemented()


@router.get(
    "/conversations/{conversation_id}",
    response_model=ConversationOut,
    dependencies=staff,
    summary="One conversation",
)
async def get_conversation(conversation_id: UUID) -> ConversationOut:
    not_implemented()


@router.patch(
    "/conversations/{conversation_id}",
    response_model=ConversationOut,
    dependencies=staff,
    summary="Assign or change status",
)
async def update_conversation(conversation_id: UUID, body: ConversationUpdate) -> ConversationOut:
    not_implemented()


@router.post(
    "/conversations/{conversation_id}/read",
    status_code=status.HTTP_204_NO_CONTENT,
    dependencies=staff,
    summary="Mark inbound messages as read",
)
async def mark_conversation_read(conversation_id: UUID) -> None:
    not_implemented()


@router.get(
    "/conversations/{conversation_id}/messages",
    response_model=Page[MessageOut],
    dependencies=staff,
    summary="Messages, newest first",
)
async def list_messages(
    conversation_id: UUID,
    limit: Limit = 50,
    offset: Offset = 0,
) -> Page[MessageOut]:
    not_implemented()


@router.post(
    "/conversations/{conversation_id}/messages",
    response_model=MessageOut,
    status_code=status.HTTP_201_CREATED,
    dependencies=staff,
    summary="Send a manual staff reply through the channel",
)
async def send_message(
    conversation_id: UUID,
    body: MessageCreate,
    idempotency_key: IdempotencyKey = None,
) -> MessageOut:
    not_implemented()
