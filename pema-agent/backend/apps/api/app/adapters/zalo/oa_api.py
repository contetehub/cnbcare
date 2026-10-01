"""Stub ``ChannelPort`` for Zalo Official Account / ZNS.

Decision 8.1 (PLAN-AI01): there is no OA and no ZNS contract yet, so nothing here talks to Zalo.
Every method that would need the OA API raises ``NotImplementedError``. Only ``kind`` and
``capabilities`` answer, so admin screens can list the channel as "not connected".
"""

from __future__ import annotations

from collections.abc import Mapping

from pema_contracts.channel import ChannelCapabilities, ChannelKind, InboundMessage, SendResult

_PENDING = (
    "TODO(AI01-OA): waiting for a Zalo Official Account and a ZNS template contract; "
    "implement OA webhook verification, event parsing and ZNS/CS message sending once both exist."
)


class ZaloOaAdapter:
    """Implements ``ChannelPort`` for ``ChannelKind.ZALO_OA``; not usable until OA/ZNS exist."""

    @property
    def kind(self) -> ChannelKind:
        return ChannelKind.ZALO_OA

    def capabilities(self) -> ChannelCapabilities:
        return ChannelCapabilities(
            channel=ChannelKind.ZALO_OA,
            supports_inbound=False,
            can_send_proactive=False,
            daily_cap=None,
            supports_templates=True,
        )

    def verify_webhook(self, headers: Mapping[str, str], body: bytes) -> bool:
        raise NotImplementedError(_PENDING)

    def parse_inbound(self, update: Mapping[str, object]) -> InboundMessage | None:
        raise NotImplementedError(_PENDING)

    async def send_text(
        self,
        conversation_ref: str,
        text: str,
        *,
        proactive: bool = False,
    ) -> SendResult:
        raise NotImplementedError(_PENDING)
