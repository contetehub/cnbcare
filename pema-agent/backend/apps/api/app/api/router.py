"""Aggregates the routers. Order here is the order of tags in the OpenAPI document."""

from __future__ import annotations

from fastapi import APIRouter
from fastapi.routing import APIRoute

from app.api.deps import API_PREFIX
from app.api.routers import (
    admin,
    agent,
    appointments,
    auth,
    conversations,
    crm,
    kb,
    patients,
    review_items,
    system,
    webhooks,
)

TAGS_METADATA: list[dict[str, str]] = [
    {"name": "auth", "description": "Session, current user, permissions."},
    {"name": "patients", "description": "Patients, Patient 360, consent."},
    {"name": "appointments", "description": "Scheduling and reception transitions."},
    {"name": "crm", "description": "CSKH tasks and contact log."},
    {"name": "conversations", "description": "Inbox and messages."},
    {"name": "webhooks", "description": "Channel webhooks (not for the FE)."},
    {"name": "review-items", "description": "Human review queue for AI output."},
    {"name": "agent", "description": "AI worker only (service token)."},
    {"name": "kb", "description": "Knowledge base (proxied to the AI service)."},
    {"name": "admin", "description": "Rules, channel settings, logs."},
    {"name": "system", "description": "Health."},
]


def unique_operation_id(route: APIRoute) -> str:
    """``<tag>_<function>`` so generated TypeScript clients get stable, readable names."""
    tag = route.tags[0] if route.tags else "api"
    return f"{str(tag).replace('-', '_')}_{route.name}"


def build_api_router() -> APIRouter:
    api = APIRouter(prefix=API_PREFIX)
    for module in (
        auth,
        patients,
        appointments,
        crm,
        conversations,
        webhooks,
        review_items,
        agent,
        kb,
        admin,
    ):
        api.include_router(module.router)
    return api


def build_system_router() -> APIRouter:
    return system.router
