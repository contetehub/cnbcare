"""Sliding-window rate limiter for inbound messages, keyed by sender."""

from __future__ import annotations

from collections import deque

from app.adapters.zalo.common import Clock, now_vn


class SlidingWindowRateLimiter:
    """Allows at most ``limit`` events per ``window_seconds`` for each key (single event loop)."""

    def __init__(self, limit: int, window_seconds: float = 60.0, *, clock: Clock = now_vn) -> None:
        if limit < 1 or window_seconds <= 0:
            raise ValueError("limit and window_seconds must be positive")
        self._limit = limit
        self._window = window_seconds
        self._clock = clock
        self._events: dict[str, deque[float]] = {}

    def allow(self, key: str) -> bool:
        """Record one event for ``key`` and return whether it is within the limit."""
        now = self._clock().timestamp()
        events = self._events.setdefault(key, deque())
        cutoff = now - self._window
        while events and events[0] <= cutoff:
            events.popleft()
        if len(events) >= self._limit:
            return False
        events.append(now)
        return True

    def purge(self) -> None:
        """Drop keys with no event left in the window (call occasionally to bound memory)."""
        cutoff = self._clock().timestamp() - self._window
        for key in [k for k, ev in self._events.items() if not ev or ev[-1] <= cutoff]:
            del self._events[key]
