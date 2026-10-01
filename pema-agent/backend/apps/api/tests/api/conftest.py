"""Fixtures of the dashboard auth tests. They live in ``pema.clinic.testing`` (shared with ``tests/clinic``)."""

from __future__ import annotations

from pema.clinic.testing import (  # noqa: F401
    app,
    client_factory,
    db,
    demo_clock,
    jwt_env,
    pg_url,
    worker_db,
    world_a,
    world_b,
)
