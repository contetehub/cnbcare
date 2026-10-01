"""Admin DTOs: channel settings (kill switch, proactive daily cap), audit log, agent runs.

CRM rule admin DTOs live in ``pema_contracts.crm`` (``CrmRuleOut`` / ``CrmRuleUpdate``).
Secrets (bot token, bridge credential) never appear in any DTO; they live in env or encrypted
columns and are write-only.
"""

from __future__ import annotations

from enum import StrEnum
from uuid import UUID

from pydantic import Field

from pema_contracts.channel import ChannelKind
from pema_contracts.common import ApiModel, JsonObject, VnDatetime
from pema_contracts.jobs import AiFlow
from pema_contracts.roles import ActorType, Role

ZALO_PERSONAL_DEFAULT_DAILY_CAP = 60
"""Default proactive messages per day for ``zalo_personal`` (decision 8.0)."""


class BridgeState(StrEnum):
    """State of the personal-account bridge as seen by the BE."""

    NOT_CONFIGURED = "not_configured"
    AWAITING_QR = "awaiting_qr"
    CONNECTED = "connected"
    BLOCKED = "blocked"
    """Account locked or rate-limited by Zalo: proactive tasks fall back to manual send."""
    DOWN = "down"


class ChannelSettingsOut(ApiModel):
    channel: ChannelKind
    enabled: bool = Field(description="Feature flag (e.g. ZALO_PERSONAL_ENABLED); off means no traffic.")
    kill_switch_on: bool = Field(
        description="When on, every proactive send is rejected with channel_kill_switch_on."
    )
    kill_switch_reason: str | None = None
    kill_switch_changed_at: VnDatetime | None = None
    kill_switch_changed_by: UUID | None = None
    daily_cap: int | None = Field(default=None, ge=0, description="Proactive messages per day.")
    proactive_sent_today: int = 0
    send_window_start: str | None = Field(default=None, pattern=r"^\d{2}:\d{2}$")
    send_window_end: str | None = Field(default=None, pattern=r"^\d{2}:\d{2}$")
    min_gap_seconds: int = 0
    max_gap_seconds: int = 0
    requires_friend: bool = False
    auto_approve_simple_reminders: bool = Field(
        default=False,
        description="Simple appointment reminders self-approve; medical content always needs a human.",
    )
    bridge_state: BridgeState | None = Field(default=None, description="Only meaningful for zalo_personal.")
    updated_at: VnDatetime | None = None
    version: int


class ChannelSettingsUpdate(ApiModel):
    version: int
    enabled: bool | None = None
    daily_cap: int | None = Field(default=None, ge=0, le=1000)
    send_window_start: str | None = Field(default=None, pattern=r"^\d{2}:\d{2}$")
    send_window_end: str | None = Field(default=None, pattern=r"^\d{2}:\d{2}$")
    min_gap_seconds: int | None = Field(default=None, ge=0, le=3600)
    max_gap_seconds: int | None = Field(default=None, ge=0, le=3600)
    auto_approve_simple_reminders: bool | None = None


class KillSwitchRequest(ApiModel):
    on: bool
    reason: str | None = Field(default=None, max_length=500)


class AuditLogOut(ApiModel):
    id: int
    occurred_at: VnDatetime
    actor_type: ActorType
    actor_user_id: UUID | None
    actor_role: Role | None
    action: str = Field(description="Dotted verb, e.g. 'review_item.approve'.")
    entity_type: str
    entity_id: str | None
    request_id: str | None = None
    details: JsonObject | None = Field(
        default=None, description="Field names and ids only; no message text, no PII values."
    )


class AgentRunOut(ApiModel):
    id: UUID
    job_id: UUID
    flow: AiFlow
    status: str
    model: str | None = None
    prompt_version: str | None = None
    started_at: VnDatetime | None = None
    finished_at: VnDatetime | None = None
    latency_ms: int | None = None
    red_flag: bool = False
    error_code: str | None = None
    review_item_id: UUID | None = None
