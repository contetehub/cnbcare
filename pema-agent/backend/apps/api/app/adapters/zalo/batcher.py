"""Batcher: merge consecutive inbound messages of one conversation into one unit of work.

Patients often send several short messages in a row. Handling each separately would trigger several
AI jobs; instead the batcher waits for a quiet period (``window_seconds`` without a new message),
bounded by ``max_wait_seconds`` since the first message and ``max_items``, then flushes once.
"""

from __future__ import annotations

import asyncio
import contextlib
import logging
from collections.abc import Awaitable, Callable
from dataclasses import dataclass, field

logger = logging.getLogger(__name__)


@dataclass(slots=True)
class _Bucket[T]:
    items: list[T] = field(default_factory=lambda: [])
    started_at: float = 0.0
    timer: asyncio.Task[None] | None = None


class MessageBatcher[T]:
    """Collect items per key; ``on_flush(key, items)`` is awaited once per batch, in arrival order."""

    def __init__(
        self,
        on_flush: Callable[[str, list[T]], Awaitable[None]],
        *,
        window_seconds: float = 3.0,
        max_wait_seconds: float = 10.0,
        max_items: int = 20,
    ) -> None:
        if window_seconds < 0 or max_wait_seconds < window_seconds or max_items < 1:
            raise ValueError("invalid batcher limits")
        self._on_flush = on_flush
        self._window = window_seconds
        self._max_wait = max_wait_seconds
        self._max_items = max_items
        self._buckets: dict[str, _Bucket[T]] = {}
        self._flushing: set[asyncio.Task[None]] = set()

    async def add(self, key: str, item: T) -> None:
        loop = asyncio.get_running_loop()
        now = loop.time()
        bucket = self._buckets.get(key)
        if bucket is None:
            bucket = _Bucket[T](started_at=now)
            self._buckets[key] = bucket
        bucket.items.append(item)
        if bucket.timer is not None:
            bucket.timer.cancel()
            bucket.timer = None
        remaining_cap = self._max_wait - (now - bucket.started_at)
        if len(bucket.items) >= self._max_items or remaining_cap <= 0 or self._window == 0:
            await self._flush(key)
            return
        delay = min(self._window, remaining_cap)
        bucket.timer = asyncio.create_task(self._wait_then_flush(key, delay))

    async def _wait_then_flush(self, key: str, delay: float) -> None:
        await asyncio.sleep(delay)
        task = asyncio.current_task()
        if task is not None:
            self._flushing.add(task)
        try:
            bucket = self._buckets.get(key)
            if bucket is not None:
                bucket.timer = None  # do not cancel ourselves while flushing
            await self._flush(key)
        finally:
            if task is not None:
                self._flushing.discard(task)

    async def _flush(self, key: str) -> None:
        bucket = self._buckets.pop(key, None)
        if bucket is None or not bucket.items:
            return
        if bucket.timer is not None:
            bucket.timer.cancel()
        try:
            await self._on_flush(key, bucket.items)
        except Exception:
            logger.exception("batch flush failed (%d items)", len(bucket.items))

    async def flush_all(self) -> None:
        """Flush every pending batch now (shutdown, tests)."""
        for key in list(self._buckets):
            await self._flush(key)
        pending = list(self._flushing)
        for task in pending:
            with contextlib.suppress(asyncio.CancelledError):
                await task

    @property
    def pending_keys(self) -> int:
        return len(self._buckets)
