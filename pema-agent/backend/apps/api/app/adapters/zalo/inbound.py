"""Inbound pipeline: raw webhook body -> verified, de-duplicated, throttled, batched ``IngestedBatch``.

Order for one webhook call (all of it before the 200 ack except the batch flush, which runs after the
quiet period):

1. verify the secret/signature through ``ChannelPort.verify_webhook`` (reject = ``DomainError``);
2. parse (``None`` = not a patient message, acknowledged and ignored);
3. de-duplicate on ``update_id`` (a repeat is acknowledged with ``duplicate=True``);
4. allowlist, then per-sender rate limit (dropped silently, still acknowledged: a non-2xx would only
   make Zalo retry);
5. identity verification (phone/code are consumed here and never reach the sink);
6. batcher: consecutive texts of one conversation are merged, flushed once under the conversation lock.

The ``InboundSink`` is the seam to the business layer (persist messages, upsert conversation, enqueue
the AI job). It must not call ``send_text`` for the same conversation from inside ``handle`` (the
conversation lock is held; a send would wait for it forever).
"""

from __future__ import annotations

import json
import logging
import re
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from typing import Any, Protocol, cast

from app.adapters.zalo.allowlist import Allowlist
from app.adapters.zalo.batcher import MessageBatcher
from app.adapters.zalo.bot_api import RecipientReachability
from app.adapters.zalo.dedupe import InMemoryUpdateDedupe, UpdateDedupeStore
from app.adapters.zalo.locks import ConversationLocks
from app.adapters.zalo.rate_limit import SlidingWindowRateLimiter
from app.adapters.zalo.verification import VerificationService, VerificationStatus
from pema_contracts.channel import ChannelKind, ChannelPort, InboundKind, InboundMessage
from pema_contracts.conversations import WebhookAck
from pema_contracts.errors import DomainError, ErrorCode

logger = logging.getLogger(__name__)

MAX_MERGED_TEXT = 2000
MAX_BODY_BYTES = 256 * 1024
_SLUG = re.compile(r"[a-z0-9][a-z0-9_-]{0,63}")

type PhoneExtractor = Callable[[Mapping[str, object]], str | None]


@dataclass(frozen=True, slots=True)
class IngestedBatch:
    """What the business layer receives: the original messages plus the merged text for the AI job."""

    clinic_slug: str
    channel: ChannelKind
    conversation_ref: str
    sender_ref: str
    messages: tuple[InboundMessage, ...]
    """Every original message, each with its own ``update_id`` (persist them one by one)."""
    merged_text: str
    """Texts joined by a newline (at most 2000 chars). Empty for unsupported kinds."""
    verified: bool
    patient_ref: str | None
    """Set only when ``verified``. While unverified the sink must not attach or reveal patient data."""


class InboundSink(Protocol):
    async def handle(self, batch: IngestedBatch) -> None: ...


class LoggingSink:
    """Default sink until B1 wires the real one: logs counts only, stores nothing."""

    async def handle(self, batch: IngestedBatch) -> None:
        logger.warning(
            "inbound batch dropped (no sink configured): channel=%s messages=%d verified=%s",
            batch.channel.value,
            len(batch.messages),
            batch.verified,
        )


@dataclass(frozen=True, slots=True)
class _Pending:
    message: InboundMessage
    verified: bool
    patient_ref: str | None


class InboundPipeline:
    def __init__(
        self,
        channel: ChannelPort,
        sink: InboundSink,
        *,
        allowlist: Allowlist | None = None,
        limiter: SlidingWindowRateLimiter | None = None,
        dedupe: UpdateDedupeStore | None = None,
        locks: ConversationLocks | None = None,
        reachability: RecipientReachability | None = None,
        verification: VerificationService | None = None,
        phone_extractor: PhoneExtractor | None = None,
        batch_window_seconds: float = 3.0,
        batch_max_wait_seconds: float = 10.0,
        batch_max_items: int = 20,
    ) -> None:
        self._channel = channel
        self._sink = sink
        self._allowlist = allowlist or Allowlist()
        self._limiter = limiter
        self._dedupe = dedupe or InMemoryUpdateDedupe()
        self._locks = locks or ConversationLocks()
        self._reachability = reachability
        self._verification = verification
        self._phone_extractor = phone_extractor
        self._batcher: MessageBatcher[_Pending] = MessageBatcher(
            self._flush,
            window_seconds=batch_window_seconds,
            max_wait_seconds=batch_max_wait_seconds,
            max_items=batch_max_items,
        )

    @property
    def kind(self) -> ChannelKind:
        return self._channel.kind

    async def aclose(self) -> None:
        """Flush pending batches (call on shutdown)."""
        await self._batcher.flush_all()

    # ------------------------------------------------------------------ entry points

    async def handle_webhook(self, clinic_slug: str, headers: Mapping[str, str], body: bytes) -> WebhookAck:
        if not _SLUG.fullmatch(clinic_slug):
            raise DomainError(ErrorCode.NOT_FOUND, "Không tìm thấy phòng khám.")
        if not self._channel.verify_webhook(headers, body):
            logger.warning("webhook rejected: channel=%s reason=bad_secret", self.kind.value)
            raise DomainError(ErrorCode.CHANNEL_WEBHOOK_REJECTED, "Webhook không hợp lệ.")
        if len(body) > MAX_BODY_BYTES:
            raise DomainError(ErrorCode.VALIDATION_FAILED, "Nội dung webhook quá lớn.")
        try:
            payload = json.loads(body)
        except ValueError:
            raise DomainError(ErrorCode.VALIDATION_FAILED, "Nội dung webhook không phải JSON.") from None
        if not isinstance(payload, dict):
            raise DomainError(ErrorCode.VALIDATION_FAILED, "Nội dung webhook không hợp lệ.")
        return await self.process_update(clinic_slug, cast("dict[str, Any]", payload))

    async def process_update(self, clinic_slug: str, payload: Mapping[str, object]) -> WebhookAck:
        message = self._channel.parse_inbound(payload)
        if message is None:
            return WebhookAck()

        scope = f"{clinic_slug}:{message.channel.value}"
        if not await self._dedupe.claim(scope, message.update_id):
            return WebhookAck(duplicate=True)

        if not self._allowlist.is_allowed(message.sender_ref):
            logger.info("inbound dropped: reason=not_allowlisted channel=%s", message.channel.value)
            return WebhookAck()
        if self._limiter is not None and not self._limiter.allow(message.sender_ref):
            logger.info("inbound dropped: reason=rate_limited channel=%s", message.channel.value)
            return WebhookAck()
        if self._reachability is not None:
            await self._reachability.mark_inbound(message.conversation_ref)

        verified, patient_ref = False, None
        if self._verification is not None:
            state = await self._verification.state(clinic_slug, message.channel, message.sender_ref)
            if state.status is VerificationStatus.VERIFIED:
                verified, patient_ref = True, state.patient_ref
            elif await self._handle_unverified(clinic_slug, message, payload):
                return WebhookAck()

        pending = _Pending(message, verified, patient_ref)
        if message.kind is InboundKind.TEXT:
            await self._batcher.add(self._key(clinic_slug, message), pending)
        else:
            await self._deliver(clinic_slug, [pending])
        return WebhookAck()

    # ------------------------------------------------------------------ internals

    @staticmethod
    def _key(clinic_slug: str, message: InboundMessage) -> str:
        return f"{clinic_slug}|{message.channel.value}|{message.conversation_ref}"

    async def _handle_unverified(
        self, clinic_slug: str, message: InboundMessage, payload: Mapping[str, object]
    ) -> bool:
        """Run verification for an unverified sender. True when the message was a credential attempt."""
        service = self._verification
        if service is None:
            return False
        shared = self._phone_extractor(payload) if self._phone_extractor else None
        credential = (
            service.credential_from_shared_phone(shared)
            if shared
            else service.credential_from_text(message.text)
        )
        if credential is not None:
            outcome = await service.attempt(clinic_slug, message.channel, message.sender_ref, credential)
            await self._reply(message, outcome.reply_text)
            return outcome.consumed
        prompt = await service.prompt_if_due(clinic_slug, message.channel, message.sender_ref)
        await self._reply(message, prompt)
        return False

    async def _reply(self, message: InboundMessage, text: str | None) -> None:
        if text is None:
            return
        try:
            result = await self._channel.send_text(message.conversation_ref, text, proactive=False)
        except Exception:
            logger.exception("verification reply failed: channel=%s", message.channel.value)
            return
        if result.error_code is not None:
            logger.warning(
                "verification reply rejected: channel=%s code=%s",
                message.channel.value,
                result.error_code.value,
            )

    async def _flush(self, key: str, items: list[_Pending]) -> None:
        clinic_slug = key.split("|", maxsplit=1)[0]
        await self._deliver(clinic_slug, items)

    async def _deliver(self, clinic_slug: str, items: list[_Pending]) -> None:
        first, last = items[0], items[-1]
        messages = tuple(item.message for item in items)
        merged = "\n".join(m.text for m in messages if m.text)[:MAX_MERGED_TEXT]
        batch = IngestedBatch(
            clinic_slug=clinic_slug,
            channel=first.message.channel,
            conversation_ref=first.message.conversation_ref,
            sender_ref=first.message.sender_ref,
            messages=messages,
            merged_text=merged,
            verified=last.verified,
            patient_ref=last.patient_ref if last.verified else None,
        )
        lock_key = f"{batch.channel.value}:{batch.conversation_ref}"
        scope = f"{clinic_slug}:{batch.channel.value}"
        try:
            async with self._locks.guard(lock_key):
                await self._sink.handle(batch)
        except Exception:
            logger.exception(
                "inbound sink failed: channel=%s messages=%d", batch.channel.value, len(messages)
            )
            for message in messages:
                await self._dedupe.release(scope, message.update_id)


class ZaloWebhookRouter:
    """What the webhook route talks to: one ``InboundPipeline`` per channel kind."""

    def __init__(self, pipelines: Mapping[ChannelKind, InboundPipeline]) -> None:
        self._pipelines = dict(pipelines)

    async def handle_webhook(
        self,
        clinic_slug: str,
        channel: ChannelKind,
        headers: Mapping[str, str],
        body: bytes,
    ) -> WebhookAck:
        pipeline = self._pipelines.get(channel)
        if pipeline is None:
            raise DomainError(ErrorCode.CHANNEL_UNAVAILABLE, "Kênh này chưa được bật.")
        return await pipeline.handle_webhook(clinic_slug, headers, body)

    async def aclose(self) -> None:
        for pipeline in self._pipelines.values():
            await pipeline.aclose()
