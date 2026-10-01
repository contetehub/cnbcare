"""Channel webhooks. No cookie: the request is authenticated by ``ChannelPort.verify_webhook``
(secret header / signature) inside the ingress that ``app.bootstrap`` installs on ``app.state``."""

from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Protocol, cast

from fastapi import APIRouter, Request

from app.api.deps import ERROR_RESPONSES
from pema_contracts.channel import ChannelKind
from pema_contracts.conversations import WebhookAck
from pema_contracts.errors import DomainError, ErrorCode

router = APIRouter(tags=["webhooks"], responses=ERROR_RESPONSES)


class WebhookIngress(Protocol):
    """Implemented by ``app.adapters.zalo.inbound.ZaloWebhookRouter`` (wired in ``app.bootstrap``)."""

    async def handle_webhook(
        self,
        clinic_slug: str,
        channel: ChannelKind,
        headers: Mapping[str, str],
        body: bytes,
    ) -> WebhookAck: ...


_REQUEST_BODY: dict[str, Any] = {
    "required": True,
    "content": {
        "application/json": {
            "schema": {
                "type": "object",
                "additionalProperties": True,
                "title": "Payload",
                "description": "Raw channel update.",
            }
        }
    },
}


@router.post(
    "/webhooks/zalo/{clinic_slug}/{channel}",
    response_model=WebhookAck,
    summary="Zalo webhook receiver (de-duplicates on update_id)",
    openapi_extra={"requestBody": _REQUEST_BODY},
)
async def zalo_webhook(clinic_slug: str, channel: ChannelKind, request: Request) -> WebhookAck:
    # The raw body is read first: the secret/signature is checked before any JSON parsing.
    ingress = cast("WebhookIngress | None", getattr(request.app.state, "webhook_ingress", None))
    if ingress is None:
        raise DomainError(ErrorCode.CHANNEL_UNAVAILABLE, "Kênh nhắn tin chưa được cấu hình.")
    body = await request.body()
    return await ingress.handle_webhook(clinic_slug, channel, request.headers, body)
