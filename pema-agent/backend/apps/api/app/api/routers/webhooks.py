"""Channel webhooks (package C1/C2 implement). No cookie: the request is authenticated by
``ChannelPort.verify_webhook`` (secret header / signature) and resolves the clinic from the slug."""

from __future__ import annotations

from typing import Annotated, Any

from fastapi import APIRouter, Body

from app.api.deps import ERROR_RESPONSES, not_implemented
from pema_contracts.channel import ChannelKind
from pema_contracts.conversations import WebhookAck

router = APIRouter(tags=["webhooks"], responses=ERROR_RESPONSES)


@router.post(
    "/webhooks/zalo/{clinic_slug}/{channel}",
    response_model=WebhookAck,
    summary="Zalo webhook receiver (de-duplicates on update_id)",
)
async def zalo_webhook(
    clinic_slug: str,
    channel: ChannelKind,
    payload: Annotated[dict[str, Any], Body(description="Raw channel update.")],
) -> WebhookAck:
    not_implemented()
