"""Sender allowlist for the pilot: only listed Zalo user ids may talk to the bot."""

from __future__ import annotations

from collections.abc import Iterable


class Allowlist:
    """Open mode when no id is configured; once any id is listed it is deny by default.

    Ids are opaque channel ids, never names or phones. They are not logged.
    """

    def __init__(self, allowed: Iterable[str] = ()) -> None:
        self._allowed = frozenset(item.strip() for item in allowed if item.strip())

    @property
    def enforced(self) -> bool:
        return bool(self._allowed)

    def is_allowed(self, sender_ref: str) -> bool:
        return not self._allowed or sender_ref in self._allowed

    @classmethod
    def from_csv(cls, value: str) -> Allowlist:
        return cls(value.split(","))
