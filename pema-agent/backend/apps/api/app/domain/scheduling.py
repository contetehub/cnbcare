"""Appointment rules without I/O: overlap, active statuses, state transitions.

Ported from ``prototype/shared/operations-data.js`` ``validate``: a booking conflicts with another
*active* appointment (anything not cancelled/missed) of the same doctor or the same patient whose
time ranges overlap. Room, buffer, doctor shifts and blocked slots are not in the AI01 schema yet;
the clinic confirms those rules before they are added.
"""

from __future__ import annotations

from datetime import datetime, timedelta
from enum import StrEnum

from pema_contracts.appointments import AppointmentStatus

INACTIVE_STATUSES: frozenset[AppointmentStatus] = frozenset(
    {AppointmentStatus.CANCELLED, AppointmentStatus.MISSED}
)
ACTIVE_STATUS_VALUES: tuple[str, ...] = tuple(
    s.value for s in AppointmentStatus if s not in INACTIVE_STATUSES
)
EDITABLE_STATUSES: frozenset[AppointmentStatus] = frozenset(
    {AppointmentStatus.BOOKED, AppointmentStatus.CONFIRMED}
)


class Transition(StrEnum):
    CHECK_IN = "check_in"
    START = "start"
    COMPLETE = "complete"
    CANCEL = "cancel"
    MISS = "miss"


_S = AppointmentStatus
TRANSITIONS: dict[Transition, tuple[frozenset[AppointmentStatus], AppointmentStatus]] = {
    Transition.CHECK_IN: (frozenset({_S.BOOKED, _S.CONFIRMED}), _S.ARRIVED),
    Transition.START: (frozenset({_S.ARRIVED}), _S.IN_PROGRESS),
    Transition.COMPLETE: (frozenset({_S.IN_PROGRESS}), _S.COMPLETED),
    Transition.CANCEL: (frozenset({_S.BOOKED, _S.CONFIRMED, _S.ARRIVED}), _S.CANCELLED),
    Transition.MISS: (frozenset({_S.BOOKED, _S.CONFIRMED}), _S.MISSED),
}


def next_status(current: AppointmentStatus, transition: Transition) -> AppointmentStatus | None:
    """Target status, or ``None`` when the transition is not allowed from ``current``."""
    allowed_from, target = TRANSITIONS[transition]
    return target if current in allowed_from else None


def ends_at(starts_at: datetime, duration_min: int) -> datetime:
    return starts_at + timedelta(minutes=duration_min)


def overlaps(start_a: datetime, duration_a: int, start_b: datetime, duration_b: int) -> bool:
    """Half-open ranges: back-to-back appointments do not overlap."""
    return start_a < ends_at(start_b, duration_b) and start_b < ends_at(start_a, duration_a)
