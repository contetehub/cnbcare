"""``ChannelPort``: the only way BE code talks to a messaging channel (Zalo Bot, Zalo personal, OA).

Design notes (PLAN-AI01 sections 3, 5.3, 8.0):

* ``zalo_personal`` is the main *proactive* channel (no OA/ZNS yet), so ``capabilities()`` must say
  whether a channel may send proactively, how many proactive messages per day, and whether the
  recipient must be a friend / must have opened a chat first. Callers (scheduler, send action) read
  these before sending; the adapter also enforces them and answers with a ``SendResult`` rejection
  instead of raising.
* ``parse_inbound``, ``verify_webhook`` and ``capabilities`` are pure and synchronous. ``send_text``
  does I/O and is ``async``.
* Rate limiting, message batching, per-conversation locking, 2000-char truncation and update_id
  de-duplication live in adapter middleware (C1/C2), not in this contract.
"""

from __future__ import annotations

from collections.abc import Mapping
from enum import StrEnum
from typing import Protocol, runtime_checkable

from pydantic import Field

from pema_contracts.common import ApiModel, JsonObject, VnDatetime
from pema_contracts.errors import ErrorCode


class ChannelKind(StrEnum):
    ZALO_BOT = "zalo_bot"
    ZALO_PERSONAL = "zalo_personal"
    ZALO_OA = "zalo_oa"
    """Stub only in AI01 (decision 8.1): ``NotImplementedError`` until an OA/ZNS contract exists."""


class InboundKind(StrEnum):
    TEXT = "text"
    UNSUPPORTED = "unsupported"
    """Image, sticker, voice, file: stored as a placeholder, never processed in AI01."""


class ChannelCapabilities(ApiModel):
    channel: ChannelKind
    supports_inbound: bool = True
    can_send_proactive: bool = Field(
        description="May the system open/continue a chat with no recent inbound message from the patient?"
    )
    daily_cap: int | None = Field(
        default=None,
        ge=0,
        description="Max proactive messages per day for this channel (default 60 for zalo_personal). "
        "None means the channel itself imposes no cap.",
    )
    requires_friend: bool = Field(
        default=False,
        description="Recipient must be a friend / have a prior conversation with the account.",
    )
    max_text_length: int = Field(default=2000, ge=1)
    min_gap_seconds: int = Field(default=0, ge=0, description="Random gap lower bound between sends.")
    max_gap_seconds: int = Field(default=0, ge=0, description="Random gap upper bound between sends.")
    send_window_start: str | None = Field(
        default=None, pattern=r"^\d{2}:\d{2}$", description="Local (+07:00) HH:MM; None = always."
    )
    send_window_end: str | None = Field(default=None, pattern=r"^\d{2}:\d{2}$")
    supports_templates: bool = False


class InboundMessage(ApiModel):
    """A normalised inbound patient message, produced by ``ChannelPort.parse_inbound``."""

    channel: ChannelKind
    update_id: str = Field(description="Channel-unique id used for de-duplication.")
    external_message_id: str | None = None
    conversation_ref: str = Field(
        description="Opaque channel conversation id (what ``send_text`` needs to reply)."
    )
    sender_ref: str = Field(description="Opaque channel user id of the sender. Identifier, not a name.")
    sender_display_name: str | None = Field(
        default=None, description="Display name from the channel; PII, never forwarded to the AI."
    )
    kind: InboundKind = InboundKind.TEXT
    text: str | None = Field(default=None, max_length=2000)
    received_at: VnDatetime


class SendStatus(StrEnum):
    SENT = "sent"
    QUEUED = "queued"
    """Accepted by the adapter (e.g. waiting for the random gap), not yet delivered."""
    REJECTED = "rejected"


class SendResult(ApiModel):
    status: SendStatus
    external_message_id: str | None = None
    sent_at: VnDatetime | None = None
    error_code: ErrorCode | None = Field(
        default=None, description="Set when status is rejected (cap reached, kill switch, not friend...)."
    )
    detail: str | None = Field(default=None, description="Short diagnostic. No PII, no message text.")


@runtime_checkable
class ChannelPort(Protocol):
    """Contract implemented by ``adapters/zalo/{bot_api,personal,oa_api}.py``."""

    @property
    def kind(self) -> ChannelKind: ...

    def capabilities(self) -> ChannelCapabilities:
        """Static description of what the channel allows. Safe to call on every request."""
        ...

    def verify_webhook(self, headers: Mapping[str, str], body: bytes) -> bool:
        """Check the webhook signature/secret. Constant-time comparison; ``False`` on any mismatch."""
        ...

    def parse_inbound(self, update: Mapping[str, object] | JsonObject) -> InboundMessage | None:
        """Normalise a raw channel update. ``None`` for updates that are not patient messages."""
        ...

    async def send_text(
        self,
        conversation_ref: str,
        text: str,
        *,
        proactive: bool = False,
    ) -> SendResult:
        """Send text to a conversation.

        ``proactive=True`` marks a message not triggered by a recent inbound message; the adapter
        applies daily cap, send window, gap and kill switch to it and rejects (never raises) when a
        guard blocks. The caller has already obtained human approval or a self-approved rule.
        """
        ...
