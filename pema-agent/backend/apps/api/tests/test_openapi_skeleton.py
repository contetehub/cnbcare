from __future__ import annotations

import re
from collections.abc import AsyncIterator
from typing import Any
from uuid import uuid4

import httpx
import pytest
import pytest_asyncio

from app.bootstrap import create_app
from app.cli.export_openapi import DEFAULT_PATH, render_openapi

HTTP_METHODS = {"get", "post", "put", "patch", "delete"}
EXPECTED_PREFIXES = [
    "/api/v1/auth/login",
    "/api/v1/me",
    "/api/v1/patients/{patient_id}/360",
    "/api/v1/appointments",
    "/api/v1/crm/tasks",
    "/api/v1/crm/activities",
    "/api/v1/conversations/{conversation_id}/messages",
    "/api/v1/review-items/{item_id}/approve",
    "/api/v1/kb/documents",
    "/api/v1/kb/search",
    "/api/v1/admin/rules",
    "/api/v1/admin/channels/{channel}/kill-switch",
    "/api/v1/admin/logs/audit",
    "/api/v1/agent/review-items",
    "/api/v1/webhooks/zalo/{clinic_slug}/{channel}",
]


@pytest_asyncio.fixture
async def client() -> AsyncIterator[httpx.AsyncClient]:
    transport = httpx.ASGITransport(app=create_app(), raise_app_exceptions=False)
    async with httpx.AsyncClient(transport=transport, base_url="http://test") as http:
        yield http


@pytest.fixture(scope="module")
def schema() -> dict[str, Any]:
    return create_app().openapi()


def test_committed_openapi_json_is_up_to_date() -> None:
    assert DEFAULT_PATH.read_text(encoding="utf-8") == render_openapi(), (
        "apps/api/openapi.json is stale: run `make openapi` and commit the result"
    )


def test_expected_endpoints_are_declared(schema: dict[str, Any]) -> None:
    missing = [p for p in EXPECTED_PREFIXES if p not in schema["paths"]]
    assert missing == []


def test_operation_ids_are_unique_and_tagged(schema: dict[str, Any]) -> None:
    ids: list[str] = []
    for path_item in schema["paths"].values():
        for method, op in path_item.items():
            if method in HTTP_METHODS:
                ids.append(op["operationId"])
                assert op["tags"], op["operationId"]
    assert len(ids) == len(set(ids))


def test_kill_switch_and_daily_cap_are_in_the_channel_settings_schema(schema: dict[str, Any]) -> None:
    props = schema["components"]["schemas"]["ChannelSettingsOut"]["properties"]
    assert {"kill_switch_on", "daily_cap", "proactive_sent_today", "bridge_state"} <= set(props)


async def test_health_is_the_only_live_endpoint(client: httpx.AsyncClient) -> None:
    resp = await client.get("/healthz")
    assert resp.status_code == 200
    assert resp.json()["status"] == "ok"


def _fill_path(path: str) -> str:
    def repl(match: re.Match[str]) -> str:
        name = match.group(1)
        if name == "channel":
            return "zalo_bot"
        if name in {"clinic_slug", "patient_ref"}:
            return "demo"
        if name == "rule_key":
            return "d1"
        return str(uuid4())

    return re.sub(r"\{(\w+)\}", repl, path)


async def test_every_get_endpoint_answers_501_with_error_envelope(
    client: httpx.AsyncClient, schema: dict[str, Any]
) -> None:
    checked = 0
    for path, item in schema["paths"].items():
        op = item.get("get")
        if op is None or path == "/healthz":
            continue
        params = {
            p["name"]: str(uuid4()) for p in op.get("parameters", []) if p["in"] == "query" and p["required"]
        }
        resp = await client.get(_fill_path(path), params=params)
        assert resp.status_code == 501, path
        assert resp.json()["error"]["code"] == "not_implemented", path
        checked += 1
    assert checked >= 15


async def test_validation_errors_use_the_error_envelope_without_echoing_input(
    client: httpx.AsyncClient,
) -> None:
    resp = await client.post("/api/v1/auth/login", json={"clinic_slug": "demo", "email": "a@example.test"})
    assert resp.status_code == 422
    body = resp.json()["error"]
    assert body["code"] == "validation_failed"
    assert "a@example.test" not in resp.text


async def test_post_with_valid_body_reaches_the_501_stub(client: httpx.AsyncClient) -> None:
    resp = await client.post(
        "/api/v1/auth/login",
        json={"clinic_slug": "demo", "email": "staff@example.test", "password": "synthetic"},
    )
    assert resp.status_code == 501
