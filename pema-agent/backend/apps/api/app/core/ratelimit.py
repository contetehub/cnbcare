"""Small in-memory login throttle (per process). Keys are hashed so no email is kept in memory."""

from __future__ import annotations

import hashlib
import time
from collections import defaultdict


class LoginThrottle:
    def __init__(self, max_failures: int, window_seconds: int) -> None:
        self._max = max_failures
        self._window = window_seconds
        self._failures: dict[str, list[float]] = defaultdict(list)

    @staticmethod
    def _key(*parts: str) -> str:
        return hashlib.sha256("|".join(parts).lower().encode()).hexdigest()

    def _recent(self, key: str) -> list[float]:
        cutoff = time.monotonic() - self._window
        recent = [t for t in self._failures[key] if t > cutoff]
        self._failures[key] = recent
        return recent

    def blocked(self, *parts: str) -> bool:
        return len(self._recent(self._key(*parts))) >= self._max

    def record_failure(self, *parts: str) -> None:
        self._recent(self._key(*parts)).append(time.monotonic())

    def reset(self, *parts: str) -> None:
        self._failures.pop(self._key(*parts), None)
