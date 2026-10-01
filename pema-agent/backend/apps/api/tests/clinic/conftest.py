"""Fixtures of the clinic tests. They live in ``pema.clinic.testing`` (shared with ``tests/api``)."""

from __future__ import annotations

from pema.clinic.testing import (  # noqa: F401
    admin,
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
