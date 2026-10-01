"""Care-context rules without I/O: lifecycle stage, day counts, intake gaps.

Lifecycle follows ``PemaCRM.profile`` in ``prototype/shared/crm-automation.js``: reactivated if the
patient came back after CSKH, new without any session, dormant after 90 days without a visit,
treating while sessions remain, otherwise returning. The CRM rule engine (package B2) owns the full
profile; these helpers only give Patient 360 and the AI care context a consistent answer.
"""

from __future__ import annotations

from datetime import date, datetime
from typing import Literal

from pema_contracts.common import VN_TZ
from pema_contracts.jobs import FollowupMilestone, IntakeField

type LifecycleStage = Literal["new", "returning", "treating", "dormant", "reactivated"]

DORMANT_AFTER_DAYS = 90
RISK_OVERDUE_DAYS = 7
RISK_STALE_TREATMENT_DAYS = 45
INTAKE_FIELDS: tuple[IntakeField, ...] = tuple(IntakeField)


def vn_date(value: datetime) -> date:
    return value.astimezone(VN_TZ).date()


def days_between(earlier: date | None, later: date) -> int | None:
    return None if earlier is None else (later - earlier).days


def lifecycle_stage(
    *,
    reactivated: bool,
    has_sessions: bool,
    days_since_last_visit: int | None,
    remaining_sessions: int,
) -> LifecycleStage:
    if reactivated:
        return "reactivated"
    if not has_sessions:
        return "new"
    if days_since_last_visit is not None and days_since_last_visit >= DORMANT_AFTER_DAYS:
        return "dormant"
    return "treating" if remaining_sessions > 0 else "returning"


def risk_level(
    *, has_next_appointment: bool, overdue_days: int, remaining_sessions: int, days_since_last_visit: int | None
) -> Literal["normal", "high"]:
    if has_next_appointment:
        return "normal"
    stale = remaining_sessions > 0 and (days_since_last_visit or 0) > RISK_STALE_TREATMENT_DAYS
    return "high" if overdue_days > RISK_OVERDUE_DAYS or stale else "normal"


def missing_intake_fields(answered: set[str]) -> list[IntakeField]:
    return [f for f in INTAKE_FIELDS if f.value not in answered]


def milestone_from_rule(rule_key: str | None) -> FollowupMilestone | None:
    try:
        return FollowupMilestone(rule_key) if rule_key else None
    except ValueError:
        return None
