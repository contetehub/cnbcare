"""The Z1 migration: channels are always on (package Z, step Z1). One head, default ``true``, every row ``true``,
up/down/up against the NAMED previous revision (``o3_0010_notifications``), never ``-1``.

New tests (no zalo-agent original). Need ``PEMA_TEST_DATABASE_URL``.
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

from pema.api.clinic_testing import API_INI, BE_PASSWORD, WORKER_PASSWORD
from pema.clinic.actions.seed_demo import SeedResult

pytestmark = pytest.mark.db

REVISION = "z1_0010_channels_on"
PREVIOUS = "o3_0010_notifications"
COMMENT_SQL = (
    "SELECT col_description('clinic.channel_setting'::regclass, "
    "(SELECT attnum FROM pg_attribute WHERE attrelid = 'clinic.channel_setting'::regclass AND attname = 'enabled'))"
)
DEFAULT_SQL = (
    "SELECT column_default FROM information_schema.columns WHERE table_schema = 'clinic' "
    "AND table_name = 'channel_setting' AND column_name = 'enabled'"
)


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
    assert len(script.get_heads()) == 1, "one alembic head"  # later steps (Z3) stack on this revision
    revision = script.get_revision(REVISION)
    assert revision is not None
    assert revision.down_revision == PREVIOUS


def test_a_new_row_starts_on_and_the_column_is_commented_as_not_read(
    admin: Engine, world: SeedResult
) -> None:
    assert _scalar(admin, DEFAULT_SQL) == "true"
    assert "Not read since Z1" in _scalar(admin, COMMENT_SQL)
    with admin.begin() as conn:
        conn.execute(
            text("INSERT INTO clinic.channel_setting (clinic_id, channel) VALUES (:c, 'zalo_oa')"),
            {"c": world.clinic_id},
        )
    assert _scalar(admin, "SELECT enabled FROM clinic.channel_setting WHERE channel = 'zalo_oa'") is True


def test_up_down_up_sets_every_row_on_and_the_downgrade_restores_the_old_default(
    pg_url: str, admin: Engine, world: SeedResult
) -> None:
    config = _config(pg_url)
    command.downgrade(config, PREVIOUS)
    assert _scalar(admin, "SELECT version_num FROM public.alembic_version_pema") == PREVIOUS
    assert _scalar(admin, DEFAULT_SQL) == "false"
    assert _scalar(admin, COMMENT_SQL) is None
    with admin.begin() as conn:
        for channel in ("zalo_personal", "zalo_bot"):
            conn.execute(
                text(
                    "INSERT INTO clinic.channel_setting (clinic_id, channel, enabled) VALUES (:c, :ch, false) "
                    "ON CONFLICT (clinic_id, channel) DO UPDATE SET enabled = false"
                ),
                {"c": world.clinic_id, "ch": channel},
            )
    assert _scalar(admin, "SELECT count(*) FROM clinic.channel_setting WHERE enabled") == 0

    command.upgrade(config, REVISION)  # to this revision, not to the head (later steps stack on it)
    assert _scalar(admin, "SELECT version_num FROM public.alembic_version_pema") == REVISION
    assert _scalar(admin, "SELECT count(*) FROM clinic.channel_setting WHERE NOT enabled") == 0
    assert _scalar(admin, "SELECT count(*) FROM clinic.channel_setting") >= 2

    command.downgrade(config, PREVIOUS)
    # rows are left as they are (the downgrade cannot know which were switched on by hand)
    assert _scalar(admin, "SELECT count(*) FROM clinic.channel_setting WHERE NOT enabled") == 0
    command.upgrade(config, "heads")
