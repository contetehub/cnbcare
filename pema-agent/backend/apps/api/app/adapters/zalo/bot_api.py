"""``ChannelPort`` for the Zalo Bot API (https://bot.zapps.me, base ``bot-api.zaloplatforms.com``).

Behaviour implemented from the official docs:

* Inbound: webhook POST with header ``X-Bot-Api-Secret-Token`` (the secret given to ``setWebhook``)
  and body ``{"ok": true, "result": {"event_name": "message.text.received", "message": {"from":
  {...}, "chat": {"id", "chat_type"}, "text", "message_id", "date": <ms>}}}``.
* Outbound: ``POST {base}/bot<TOKEN>/sendMessage`` with ``{"chat_id", "text"}`` (1..2000 chars).

The bot may only answer users who talked to it first. ``capabilities().can_send_proactive`` is
therefore False; ``send_text(proactive=True)`` is accepted only for a chat the injected
``RecipientReachability`` knows has messaged the bot, and then passes kill switch, send window and
the daily cap. Every guard answers with a rejected ``SendResult``, never an exception.

The token is part of the request URL: this module never logs URLs, exception messages or response
bodies, and lowers the ``httpx`` logger to WARNING because httpx logs request URLs at INFO.
"""

from __future__ import annotations

import asyncio
import hmac
import logging
from collections.abc import Awaitable, Callable, Mapping
from datetime import UTC, datetime
from typing import Any, Protocol, cast

import httpx

from app.adapters.zalo.common import Clock, now_vn, within_window
from app.adapters.zalo.config import BotApiConfig
from app.adapters.zalo.locks import ConversationLocks
from app.adapters.zalo.quota import (
    InMemoryLedger,
    ProactiveLedger,
    SendPolicy,
    SendPolicyProvider,
    StaticSendPolicy,
)
from app.adapters.zalo.text_split import split_text
from pema_contracts.channel import (
    ChannelCapabilities,
    ChannelKind,
    InboundKind,
    InboundMessage,
    SendResult,
    SendStatus,
)
from pema_contracts.errors import ErrorCode

logger = logging.getLogger(__name__)

SECRET_HEADER = "x-bot-api-secret-token"  # noqa: S105 (header name, not a secret)
MAX_TEXT_LENGTH = 2000
TEXT_EVENT = "message.text.received"

type Sleep = Callable[[float], Awaitable[None]]


class RecipientReachability(Protocol):
    async def has_messaged_bot(self, conversation_ref: str) -> bool:
        """True when this chat has sent the bot at least one message (so the bot may write back)."""
        ...

    async def mark_inbound(self, conversation_ref: str) -> None: ...


class InMemoryReachability:
    """Per-process set of chats that messaged the bot. A DB-backed one (channel_identity) is B1's call."""

    def __init__(self) -> None:
        self._seen: set[str] = set()

    async def has_messaged_bot(self, conversation_ref: str) -> bool:
        return conversation_ref in self._seen

    async def mark_inbound(self, conversation_ref: str) -> None:
        self._seen.add(conversation_ref)


def _as_dict(value: object) -> dict[str, Any] | None:
    return cast("dict[str, Any]", value) if isinstance(value, dict) else None


def _event_body(update: Mapping[str, object]) -> dict[str, Any]:
    """Webhook bodies wrap the event in ``result``; accept the bare event too (``getUpdates`` style)."""
    wrapped = _as_dict(update.get("result"))
    return wrapped if wrapped is not None else dict(update)


def extract_shared_phone(update: Mapping[str, object]) -> str | None:
    """Phone number a user shared through a contact message, if the update carries one.

    The public docs do not describe a contact event, so this reads the common shapes
    (``message.contact.phone_number|phone``, ``message.phone``) and returns the raw value. The caller
    must normalise and hash it immediately and never log or store it.
    """
    message = _as_dict(_event_body(update).get("message"))
    if message is None:
        return None
    contact = _as_dict(message.get("contact"))
    for source, keys in ((contact, ("phone_number", "phone")), (message, ("phone_number", "phone"))):
        if source is None:
            continue
        for key in keys:
            value = source.get(key)
            if isinstance(value, str) and value.strip():
                return value.strip()
    return None


class ZaloBotApiAdapter:
    """Implements ``ChannelPort`` for ``ChannelKind.ZALO_BOT``."""

    def __init__(
        self,
        config: BotApiConfig,
        *,
        http: httpx.AsyncClient | None = None,
        policy: SendPolicyProvider | None = None,
        ledger: ProactiveLedger | None = None,
        reachability: RecipientReachability | None = None,
        locks: ConversationLocks | None = None,
        clock: Clock = now_vn,
        sleep: Sleep = asyncio.sleep,
    ) -> None:
        # httpx logs full request URLs (which contain the token) at INFO.
        logging.getLogger("httpx").setLevel(logging.WARNING)
        logging.getLogger("httpcore").setLevel(logging.WARNING)
        self._config = config
        self._owns_http = http is None
        self._http = http or httpx.AsyncClient(timeout=config.request_timeout_seconds)
        self._policy = policy or StaticSendPolicy(
            SendPolicy(
                kill_switch_on=config.proactive_kill_switch,
                daily_cap=config.proactive_daily_cap,
                window_start=config.proactive_window_start,
                window_end=config.proactive_window_end,
            )
        )
        self._ledger = ledger or InMemoryLedger(clock=clock)
        self.reachability: RecipientReachability = reachability or InMemoryReachability()
        self.locks = locks or ConversationLocks()
        self._clock = clock
        self._sleep = sleep

    async def aclose(self) -> None:
        if self._owns_http:
            await self._http.aclose()

    # ------------------------------------------------------------------ ChannelPort

    @property
    def kind(self) -> ChannelKind:
        return ChannelKind.ZALO_BOT

    def capabilities(self) -> ChannelCapabilities:
        return ChannelCapabilities(
            channel=ChannelKind.ZALO_BOT,
            supports_inbound=True,
            can_send_proactive=False,
            daily_cap=None,
            requires_friend=False,
            max_text_length=MAX_TEXT_LENGTH,
            supports_templates=False,
        )

    def verify_webhook(self, headers: Mapping[str, str], body: bytes) -> bool:
        """Constant-time compare of ``X-Bot-Api-Secret-Token`` with the configured secret.

        Fails closed when no secret is configured. ``body`` is unused: Zalo sends a shared secret,
        not a body signature.
        """
        secret = self._config.webhook_secret
        if secret is None or not secret.get_secret_value():
            return False
        received = next((v for k, v in headers.items() if k.lower() == SECRET_HEADER), None)
        if received is None:
            return False
        return hmac.compare_digest(received.encode("utf-8"), secret.get_secret_value().encode("utf-8"))

    def parse_inbound(self, update: Mapping[str, object]) -> InboundMessage | None:
        body = _event_body(update)
        event_name = body.get("event_name")
        message = _as_dict(body.get("message"))
        if not isinstance(event_name, str) or not event_name.startswith("message.") or message is None:
            return None
        sender = _as_dict(message.get("from"))
        chat = _as_dict(message.get("chat"))
        if sender is None or chat is None or sender.get("is_bot") is True:
            return None
        sender_id, chat_id = sender.get("id"), chat.get("id")
        if not isinstance(sender_id, str) or not isinstance(chat_id, str) or not sender_id or not chat_id:
            return None
        chat_type = chat.get("chat_type")
        if isinstance(chat_type, str) and chat_type.upper() != "PRIVATE":
            return None
        message_id = message.get("message_id")
        message_id = message_id if isinstance(message_id, str) and message_id else None
        raw_update_id = body.get("update_id", update.get("update_id"))
        update_id = str(raw_update_id) if isinstance(raw_update_id, (str, int)) else message_id
        if update_id is None:
            logger.warning("zalo_bot update without update_id or message_id was dropped")
            return None

        text = message.get("text")
        is_text = event_name == TEXT_EVENT and isinstance(text, str) and text.strip() != ""
        display_name = sender.get("display_name")
        return InboundMessage(
            channel=ChannelKind.ZALO_BOT,
            update_id=update_id,
            external_message_id=message_id,
            conversation_ref=chat_id,
            sender_ref=sender_id,
            sender_display_name=display_name if isinstance(display_name, str) else None,
            kind=InboundKind.TEXT if is_text else InboundKind.UNSUPPORTED,
            text=cast("str", text).strip()[:MAX_TEXT_LENGTH] if is_text else None,
            received_at=self._received_at(message.get("date")),
        )

    async def send_text(
        self,
        conversation_ref: str,
        text: str,
        *,
        proactive: bool = False,
    ) -> SendResult:
        token = self._config.token
        if token is None or not token.get_secret_value():
            return self._reject(ErrorCode.CHANNEL_UNAVAILABLE, "bot_token_missing")
        parts = split_text(text, MAX_TEXT_LENGTH)
        if not parts:
            return self._reject(ErrorCode.VALIDATION_FAILED, "empty_text")
        policy = await self._policy.get()
        if not policy.enabled:
            return self._reject(ErrorCode.CHANNEL_UNAVAILABLE, "channel_disabled")

        reserved = False
        if proactive:
            blocked = await self._proactive_block(conversation_ref, policy)
            if blocked is not None:
                return blocked
            reserved = True

        result = await self._send_parts(conversation_ref, parts, token.get_secret_value())
        if reserved and result.status is SendStatus.REJECTED and "partial" not in (result.detail or ""):
            await self._ledger.release()
        return result

    # ------------------------------------------------------------------ operations helpers

    async def set_webhook(self, url: str) -> bool:
        """Register ``url`` with the configured secret token (one-off setup, not on the hot path)."""
        secret = self._config.webhook_secret
        token = self._config.token
        if token is None or secret is None:
            return False
        payload = {"url": url, "secret_token": secret.get_secret_value()}
        data = await self._call(token.get_secret_value(), "setWebhook", payload)
        return bool(data and data.get("ok") is True)

    async def get_me(self) -> bool:
        """Connectivity check for the admin screen: True when the token is accepted."""
        token = self._config.token
        if token is None:
            return False
        data = await self._call(token.get_secret_value(), "getMe", {})
        return bool(data and data.get("ok") is True)

    # ------------------------------------------------------------------ internals

    def _received_at(self, raw: object) -> datetime:
        if isinstance(raw, (int, float)) and not isinstance(raw, bool) and raw > 0:
            try:
                return datetime.fromtimestamp(raw / 1000, tz=UTC)
            except (OverflowError, OSError, ValueError):
                pass
        return self._clock()

    @staticmethod
    def _reject(code: ErrorCode, detail: str) -> SendResult:
        return SendResult(status=SendStatus.REJECTED, error_code=code, detail=detail)

    async def _proactive_block(self, conversation_ref: str, policy: SendPolicy) -> SendResult | None:
        if policy.kill_switch_on:
            return self._reject(ErrorCode.CHANNEL_KILL_SWITCH_ON, "kill_switch_on")
        if not await self.reachability.has_messaged_bot(conversation_ref):
            return self._reject(ErrorCode.CHANNEL_RECIPIENT_NOT_REACHABLE, "recipient_never_messaged_bot")
        if not within_window(self._clock(), policy.window_start, policy.window_end):
            return self._reject(ErrorCode.CHANNEL_OUTSIDE_SEND_WINDOW, "outside_send_window")
        if not await self._ledger.try_reserve(policy.daily_cap):
            return self._reject(ErrorCode.CHANNEL_DAILY_CAP_REACHED, "daily_cap_reached")
        return None

    async def _send_parts(self, conversation_ref: str, parts: list[str], token: str) -> SendResult:
        last_id: str | None = None
        async with self.locks.guard(f"{ChannelKind.ZALO_BOT.value}:{conversation_ref}"):
            for index, part in enumerate(parts):
                data = await self._call(token, "sendMessage", {"chat_id": conversation_ref, "text": part})
                outcome = self._interpret_send(data)
                if isinstance(outcome, SendResult):
                    if index == 0:
                        return outcome
                    code = outcome.error_code or ErrorCode.INTERNAL
                    return self._reject(code, f"partial_send_{index}_of_{len(parts)}")
                last_id = outcome
        return SendResult(
            status=SendStatus.SENT,
            external_message_id=last_id,
            sent_at=self._clock(),
        )

    def _interpret_send(self, data: Mapping[str, object] | None) -> str | SendResult:
        """Message id on success, otherwise a rejected ``SendResult``."""
        if data is None:
            return self._reject(ErrorCode.CHANNEL_UNAVAILABLE, "transport_error")
        status = data.get("_http_status")
        if data.get("ok") is True:
            result = _as_dict(data.get("result")) or {}
            message_id = result.get("message_id")
            return message_id if isinstance(message_id, str) else ""
        if status == 429:
            return self._reject(ErrorCode.RATE_LIMITED, "channel_rate_limited")
        if status in (400, 404):
            return self._reject(ErrorCode.CHANNEL_RECIPIENT_NOT_REACHABLE, f"http_{status}")
        return self._reject(ErrorCode.CHANNEL_UNAVAILABLE, f"http_{status}")

    async def _call(self, token: str, method: str, payload: Mapping[str, object]) -> dict[str, Any] | None:
        """POST one API call with bounded retries. Returns the JSON body plus ``_http_status``.

        ``None`` means no HTTP response at all. Never logs the URL, payload or response body.
        """
        url = f"{self._config.api_base_url.rstrip('/')}/bot{token}/{method}"
        for attempt in range(self._config.max_retries + 1):
            try:
                response = await self._http.post(url, json=dict(payload))
            except httpx.HTTPError as exc:
                logger.warning("zalo_bot %s transport error: %s", method, type(exc).__name__)
            else:
                retryable = response.status_code == 429 or response.status_code >= 500
                if not retryable or attempt == self._config.max_retries:
                    return self._body(response)
                logger.warning("zalo_bot %s http %d, retrying", method, response.status_code)
            if attempt < self._config.max_retries:
                await self._sleep(0.5 * (2**attempt))
        return None

    @staticmethod
    def _body(response: httpx.Response) -> dict[str, Any]:
        try:
            parsed = _as_dict(response.json())
        except ValueError:
            parsed = None
        body = parsed or {}
        body["_http_status"] = response.status_code
        if response.status_code >= 400:
            body["ok"] = False
        return body
