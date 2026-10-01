"""Audit log reader (package B1 implements). Append-only; there is no write or delete endpoint."""

from __future__ import annotations

from uuid import UUID

from pema.api.deps import Limit, Offset, admin_router, not_implemented
from pema_contracts.admin import AuditLogOut
from pema_contracts.common import Page, VnDatetime

router = admin_router("logs", "admin-audit")


@router.get("/audit", response_model=Page[AuditLogOut], summary="Audit log (append-only)")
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
