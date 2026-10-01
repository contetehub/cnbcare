"""CRM automation rules admin (package B2 implements)."""

from __future__ import annotations

from pema.api.deps import admin_router, not_implemented
from pema_contracts.crm import CrmRuleOut, CrmRuleUpdate, RuleKey

router = admin_router("rules", "admin-crm")


@router.get("", response_model=list[CrmRuleOut], summary="The 10 CRM automation rules")
async def list_rules() -> list[CrmRuleOut]:
    not_implemented()


@router.patch("/{rule_key}", response_model=CrmRuleOut, summary="Tune a rule (version lock)")
async def update_rule(rule_key: RuleKey, body: CrmRuleUpdate) -> CrmRuleOut:
    not_implemented()
