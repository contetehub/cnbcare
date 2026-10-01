"""First-line de-duplication of channel updates.

The authoritative guard is the unique index ``message_update_dedupe_idx`` on
``clinic.message (clinic_id, channel, update_id)``: whoever persists the inbound message (B1 action)
must treat a unique violation as ``duplicate=True``. This store only avoids doing the work twice
(AI jobs, verification replies) when the channel retries a webhook within a short time.
"""

from __future__ import annotations

from collections import OrderedDict
from typing import Protocol

from app.adapters.zalo.common import Clock, now_vn


class UpdateDedupeStore(Protocol):
    async def claim(self, scope: str, update_id: str) -> bool:
        """Return True the first time ``(scope, update_id)`` is seen, False for a repeat."""
        ...

    async def release(self, scope: str, update_id: str) -> None:
        """Forget a claim (processing failed and the channel may retry)."""
        ...


class InMemoryUpdateDedupe:
    """Bounded TTL set. Single process only; a multi-process deployment relies on the DB index."""

    def __init__(
        self,
        *,
        ttl_seconds: float = 24 * 3600,
        max_entries: int = 50_000,
        clock: Clock = now_vn,
    ) -> None:
        self._ttl = ttl_seconds
        self._max = max_entries
        self._clock = clock
        self._seen: OrderedDict[tuple[str, str], float] = OrderedDict()

    def _evict(self, now: float) -> None:
        while self._seen:
            key, stamp = next(iter(self._seen.items()))
            if now - stamp > self._ttl or len(self._seen) > self._max:
                del self._seen[key]
            else:
                break

    async def claim(self, scope: str, update_id: str) -> bool:
        now = self._clock().timestamp()
        self._evict(now)
        key = (scope, update_id)
        if key in self._seen:
            return False
        self._seen[key] = now
        return True

    async def release(self, scope: str, update_id: str) -> None:
        self._seen.pop((scope, update_id), None)
