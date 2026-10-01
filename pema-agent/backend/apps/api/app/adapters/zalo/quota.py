"""Proactive-send guards: kill switch, send window and the per-day quota.

``SendPolicyProvider`` is how the adapter reads the admin-editable ``clinic.channel_setting``
(kill switch, daily cap, window). The DB-backed provider belongs to the actions/bootstrap side (B1);
``StaticSendPolicy`` is the env-driven default. ``ProactiveLedger`` counts proactive sends per local
day; ``InMemoryLedger`` is per process (a DB-backed one can replace it without touching the adapter).
"""

from __future__ import annotations

from dataclasses import dataclass
from datetime import date
from typing import Protocol

from app.adapters.zalo.common import Clock, local_day, now_vn


@dataclass(frozen=True, slots=True)
class SendPolicy:
    enabled: bool = True
    kill_switch_on: bool = False
    daily_cap: int | None = 60
    window_start: str | None = None
    window_end: str | None = None


class SendPolicyProvider(Protocol):
    async def get(self) -> SendPolicy: ...


class StaticSendPolicy:
    def __init__(self, policy: SendPolicy) -> None:
        self._policy = policy

    async def get(self) -> SendPolicy:
        return self._policy


class ProactiveLedger(Protocol):
    async def try_reserve(self, cap: int | None) -> bool:
        """Atomically take one slot of today's quota. ``cap=None`` never blocks (still counts)."""
        ...

    async def release(self) -> None:
        """Give back the slot taken by the last successful ``try_reserve`` (send failed)."""
        ...

    async def sent_today(self) -> int: ...


class InMemoryLedger:
    def __init__(self, *, clock: Clock = now_vn) -> None:
        self._clock = clock
        self._day: date | None = None
        self._count = 0

    def _roll(self) -> None:
        today = local_day(self._clock())
        if today != self._day:
            self._day = today
            self._count = 0

    async def try_reserve(self, cap: int | None) -> bool:
        self._roll()
        if cap is not None and self._count >= cap:
            return False
        self._count += 1
        return True

    async def release(self) -> None:
        self._roll()
        self._count = max(0, self._count - 1)

    async def sent_today(self) -> int:
        self._roll()
        return self._count
