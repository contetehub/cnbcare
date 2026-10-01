"""Small shared helpers for the Zalo adapters: injectable clock and VN-local time helpers."""

from __future__ import annotations

from collections.abc import Callable
from datetime import date, datetime, time

from pema_contracts.common import now_vn, to_vn

type Clock = Callable[[], datetime]
"""Returns the current aware datetime. Injected in tests so no test sleeps for real time."""

__all__ = ["Clock", "local_day", "now_vn", "parse_hhmm", "within_window"]


def local_day(moment: datetime) -> date:
    """Calendar day at +07:00 (the day a daily cap resets on)."""
    return to_vn(moment).date()


def parse_hhmm(value: str) -> time:
    hours, minutes = value.split(":", maxsplit=1)
    return time(int(hours), int(minutes))


def within_window(moment: datetime, start: str | None, end: str | None) -> bool:
    """True when ``moment`` (local +07:00) is inside ``[start, end)``. ``None`` bounds mean always.

    A window whose end is before its start wraps past midnight.
    """
    if start is None or end is None:
        return True
    current = to_vn(moment).time()
    begin, finish = parse_hhmm(start), parse_hhmm(end)
    if begin <= finish:
        return begin <= current < finish
    return current >= begin or current < finish
