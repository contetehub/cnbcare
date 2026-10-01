"""Admin: CRM rules, channel settings (kill switch, proactive cap), audit and agent logs."""

from __future__ import annotations

from uuid import UUID

from fastapi import APIRouter, Security

from app.api.deps import ERROR_RESPONSES, Limit, Offset, cookie_scheme, not_implemented
from pema_contracts.admin import (
    AgentRunOut,
    AuditLogOut,
    ChannelSettingsOut,
    ChannelSettingsUpdate,
    KillSwitchRequest,
)
from pema_contracts.channel import ChannelKind
from pema_contracts.common import Page, VnDatetime
from pema_contracts.crm import CrmRuleOut, CrmRuleUpdate, RuleKey
from pema_contracts.jobs import AiFlow

router = APIRouter(
    prefix="/admin",
    tags=["admin"],
    responses=ERROR_RESPONSES,
    dependencies=[Security(cookie_scheme)],
)


@router.get("/rules", response_model=list[CrmRuleOut], summary="The 10 CRM automation rules")
async def list_rules() -> list[CrmRuleOut]:
    not_implemented()


@router.patch("/rules/{rule_key}", response_model=CrmRuleOut, summary="Tune a rule (version lock)")
async def update_rule(rule_key: RuleKey, body: CrmRuleUpdate) -> CrmRuleOut:
    not_implemented()


@router.get("/channels", response_model=list[ChannelSettingsOut], summary="Channel settings and state")
async def list_channels() -> list[ChannelSettingsOut]:
    not_implemented()


@router.get(
    "/channels/{channel}",
    response_model=ChannelSettingsOut,
    summary="One channel (zalo_personal includes kill switch, daily cap, bridge state)",
)
async def get_channel(channel: ChannelKind) -> ChannelSettingsOut:
    not_implemented()


@router.put("/channels/{channel}", response_model=ChannelSettingsOut, summary="Update channel settings")
async def update_channel(channel: ChannelKind, body: ChannelSettingsUpdate) -> ChannelSettingsOut:
    not_implemented()


@router.post(
    "/channels/{channel}/kill-switch",
    response_model=ChannelSettingsOut,
    summary="Turn the proactive-send kill switch on or off (audited)",
)
async def set_kill_switch(channel: ChannelKind, body: KillSwitchRequest) -> ChannelSettingsOut:
    not_implemented()


@router.get("/logs/audit", response_model=Page[AuditLogOut], summary="Audit log (append-only)")
async def list_audit_logs(
    actor_user_id: UUID | None = None,
    action: str | None = None,
    entity_type: str | None = None,
    occurred_from: VnDatetime | None = None,
    occurred_to: VnDatetime | None = None,
    limit: Limit = 50,
    offset: Offset = 0,
) -> Page[AuditLogOut]:
    not_implemented()


@router.get("/logs/agent-runs", response_model=Page[AgentRunOut], summary="AI worker runs (no content)")
async def list_agent_runs(
    flow: AiFlow | None = None,
    red_flag: bool | None = None,
    limit: Limit = 50,
    offset: Offset = 0,
) -> Page[AgentRunOut]:
    not_implemented()
