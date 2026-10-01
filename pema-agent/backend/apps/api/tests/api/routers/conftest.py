"""Route test plumbing: a FastAPI app with the real router tree and the C2 services of ``build_test_rig`` installed."""

from __future__ import annotations

from collections.abc import AsyncIterator, Callable

import httpx
import pytest
from fastapi import FastAPI

from pema.api.errors import install_error_handlers
from pema.api.router import build_api_router
from pema.channels.zalo_personal.service_testing import TestRig

ClientFactory = Callable[[TestRig], httpx.AsyncClient]


@pytest.fixture
async def make_client() -> AsyncIterator[ClientFactory]:
    opened: list[httpx.AsyncClient] = []

    def make(rig: TestRig) -> httpx.AsyncClient:
        app = FastAPI()
        install_error_handlers(app)
        app.include_router(build_api_router())
        app.state.c2_services = rig.services
        client = httpx.AsyncClient(
            transport=httpx.ASGITransport(app=app, raise_app_exceptions=False), base_url="http://test"
        )
        opened.append(client)
        return client

    yield make
    for client in opened:
        await client.aclose()
