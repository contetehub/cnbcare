"""The Z3 migration: one head, the data step, the notice function, grants, up/down/up (package Z, step Z3).

New tests (no zalo-agent original). Need ``PEMA_TEST_DATABASE_URL``. The downgrade goes to the NAMED previous
revision (``o3_0010_notifications``), never ``-1``, with rows that only matter to the new schema in place
(an ``inbound.held`` outbox row).
"""

from __future__ import annotations

import os
from typing import Any

import pytest
from alembic import command
from alembic.config import Config
from alembic.script import ScriptDirectory
from sqlalchemy import text
from sqlalchemy.engine import Engine

from pema.api.clinic_testing import API_INI, BE_PASSWORD, WORKER_PASSWORD, record_inbound
from pema.clinic.actions.seed_demo import SeedResult
from pema.core.db import ClinicDatabase

pytestmark = pytest.mark.db

REVISION = "z3_0010_ai_follows_holder"
PREVIOUS = "o3_0010_notifications"
FUNCTION = "clinic_agent.notify_inbound_held(text, text)"


def _config(pg_url: str) -> Config:
    os.environ["PEMA_MIGRATION_DATABASE_URL"] = pg_url
    os.environ["PEMA_BE_APP_PASSWORD"] = BE_PASSWORD
    os.environ["PEMA_AGENT_WORKER_PASSWORD"] = WORKER_PASSWORD
    return Config(str(API_INI))


def _scalar(engine: Engine, sql: str, **params: Any) -> Any:
    with engine.connect() as conn:
        return conn.execute(text(sql), params).scalar()


def test_there_is_one_head_and_it_stacks_on_o3(pg_url: str) -> None:
    script = ScriptDirectory.from_config(_config(pg_url))
    assert len(script.get_heads()) == 1, "one alembic head"
    revision = script.get_revision(REVISION)
    assert revision is not None
    assert revision.down_revision == PREVIOUS
    assert script.get_current_head() == REVISION


def test_both_runtime_roles_may_run_the_notice_function_and_the_public_may_not(
    admin: Engine, world: SeedResult
) -> None:
    for role in ("agent_worker", "be_app"):
        assert _scalar(
            admin,
            f"SELECT has_function_privilege('{role}', '{FUNCTION}', 'EXECUTE')",
        ), role
    assert not _scalar(admin, f"SELECT has_function_privilege('public', '{FUNCTION}', 'EXECUTE')")


async def test_up_down_up_keeps_the_switches_the_upgrade_turned_off(
    db: ClinicDatabase, admin: Engine, world: SeedResult, add_account: Any, pg_url: str
) -> None:
    add_account("long", channel="zalo_bot", label="Long")
    held = await record_inbound(db, world, thread="held-thread", text="Tin mẫu")
    free = await record_inbound(db, world, thread="free-thread", text="Tin mẫu")
    with admin.begin() as conn:
        for thread in ("held-thread", "free-thread"):
            conn.execute(
                text(
                    "INSERT INTO agent.threads (clinic_id, account_id, thread_id, thread_type, bot_enabled) "
                    "VALUES (:c, 'long', :t, 0, true)"
                ),
                {"c": world.clinic_id, "t": thread},
            )
        conn.execute(
            text("UPDATE clinic.conversation SET account_id = 'long', assigned_user_id = :u WHERE id = :i"),
            {"u": world.users["cs.maianh"], "i": held.conversation_id},
        )
        conn.execute(
            text("UPDATE clinic.conversation SET account_id = 'long' WHERE id = :i"),
            {"i": free.conversation_id},
        )
        conn.execute(
            text(
                "INSERT INTO clinic.notification_outbox (clinic_id, kind, recipient_kind, conversation_id, "
                "payload) VALUES (:c, 'inbound.held', 'team_group', :i, CAST('{}' AS jsonb))"
            ),
            {"c": world.clinic_id, "i": held.conversation_id},
        )

    config = _config(pg_url)
    command.downgrade(config, PREVIOUS)
    assert _scalar(admin, "SELECT version_num FROM public.alembic_version_pema") == PREVIOUS
    assert not _scalar(
        admin, "SELECT to_regprocedure('clinic_agent.notify_inbound_held(text, text)') IS NOT NULL"
    )

    command.upgrade(config, "heads")
    assert _scalar(admin, "SELECT version_num FROM public.alembic_version_pema") == REVISION
    # the data step: the held conversation's thread is off, the free one's is on
    assert _scalar(admin, "SELECT bot_enabled FROM agent.threads WHERE thread_id = 'held-thread'") is False
    assert _scalar(admin, "SELECT bot_enabled FROM agent.threads WHERE thread_id = 'free-thread'") is True
    # a downgrade does not turn anything back on (an AI that stays quiet is the safe side)
    command.downgrade(config, PREVIOUS)
    assert _scalar(admin, "SELECT bot_enabled FROM agent.threads WHERE thread_id = 'held-thread'") is False
    command.upgrade(config, "heads")
