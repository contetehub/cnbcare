"""DDL acceptance tests on a clean Postgres (pgvector image).

Set ``PEMA_TEST_DATABASE_URL`` to a superuser URL of a throwaway database, for example::

    docker run -d --name pema-pg-test -e POSTGRES_PASSWORD=testpw -e POSTGRES_DB=pema \\
        -p 127.0.0.1:55432:5432 pgvector/pgvector:pg17
    PEMA_TEST_DATABASE_URL=postgresql+psycopg://postgres:testpw@127.0.0.1:55432/pema make test-db

Without the variable every test here is skipped. The fixture drops the ``clinic`` and ``ai`` schemas
first and re-runs both alembic histories, so never point it at data you care about.
"""

from __future__ import annotations

import os
import uuid
from collections.abc import Iterator
from pathlib import Path

import pytest
from alembic import command
from alembic.config import Config
from sqlalchemy import Engine, create_engine, text
from sqlalchemy.engine import make_url
from sqlalchemy.exc import DBAPIError, IntegrityError, ProgrammingError

BACKEND = Path(__file__).resolve().parents[1]
API_INI = BACKEND / "apps" / "api" / "alembic.ini"
AI_INI = BACKEND / "apps" / "ai_worker" / "alembic.ini"
BE_PASSWORD = "be-app-test-secret"
AI_PASSWORD = "ai-service-test-secret"

pytestmark = pytest.mark.db

ADMIN_URL = os.environ.get("PEMA_TEST_DATABASE_URL")
if not ADMIN_URL:
    pytest.skip("PEMA_TEST_DATABASE_URL not set; no Postgres to test against", allow_module_level=True)


def _reset(engine: Engine) -> None:
    with engine.begin() as conn:
        conn.execute(text("DROP SCHEMA IF EXISTS clinic CASCADE"))
        conn.execute(text("DROP SCHEMA IF EXISTS ai CASCADE"))
        conn.execute(text("DROP TABLE IF EXISTS public.alembic_version_clinic"))
        conn.execute(text("DROP TABLE IF EXISTS public.alembic_version_ai"))


@pytest.fixture(scope="module")
def admin_engine() -> Iterator[Engine]:
    assert ADMIN_URL is not None
    os.environ["PEMA_MIGRATION_DATABASE_URL"] = ADMIN_URL
    os.environ["PEMA_BE_APP_PASSWORD"] = BE_PASSWORD
    os.environ["PEMA_AI_SERVICE_PASSWORD"] = AI_PASSWORD
    engine = create_engine(ADMIN_URL)
    _reset(engine)
    command.upgrade(Config(str(API_INI)), "head")
    command.upgrade(Config(str(AI_INI)), "head")
    yield engine
    engine.dispose()


def _role_engine(role: str, password: str) -> Engine:
    assert ADMIN_URL is not None
    return create_engine(make_url(ADMIN_URL).set(username=role, password=password))


@pytest.fixture(scope="module")
def be_engine(admin_engine: Engine) -> Iterator[Engine]:
    engine = _role_engine("be_app", BE_PASSWORD)
    yield engine
    engine.dispose()


@pytest.fixture(scope="module")
def ai_engine(admin_engine: Engine) -> Iterator[Engine]:
    engine = _role_engine("ai_service", AI_PASSWORD)
    yield engine
    engine.dispose()


@pytest.fixture(scope="module")
def two_clinics(admin_engine: Engine) -> tuple[uuid.UUID, uuid.UUID]:
    clinic_a, clinic_b = uuid.uuid4(), uuid.uuid4()
    with admin_engine.begin() as conn:
        for clinic_id, slug in ((clinic_a, "clinic-a"), (clinic_b, "clinic-b")):
            conn.execute(
                text("INSERT INTO clinic.clinic (id, slug, name) VALUES (:id, :slug, :name)"),
                {"id": clinic_id, "slug": slug, "name": f"Synthetic {slug}"},
            )
            conn.execute(
                text(
                    "INSERT INTO clinic.patient (clinic_id, code, full_name) "
                    "VALUES (:c, 'P001', 'Synthetic Patient')"
                ),
                {"c": clinic_id},
            )
    return clinic_a, clinic_b


CLINIC_TABLES = {
    "clinic", "user_account", "patient", "episode", "treatment_plan", "treatment_session",
    "appointment", "crm_rule", "crm_task", "crm_activity", "channel_setting", "channel_identity",
    "conversation", "message", "review_item", "consent", "audit_log",
}  # fmt: skip
AI_TABLES = {"kb_document", "kb_chunk", "job", "run"}


def _tables(engine: Engine, schema: str) -> set[str]:
    with engine.connect() as conn:
        rows = conn.execute(
            text("SELECT table_name FROM information_schema.tables WHERE table_schema = :s"),
            {"s": schema},
        )
        return {r[0] for r in rows}


def test_schemas_contain_expected_tables(admin_engine: Engine) -> None:
    assert _tables(admin_engine, "clinic") >= CLINIC_TABLES
    assert _tables(admin_engine, "ai") >= AI_TABLES


def test_every_clinic_table_has_rls_enabled(admin_engine: Engine) -> None:
    with admin_engine.connect() as conn:
        rows = conn.execute(
            text(
                "SELECT c.relname, c.relrowsecurity FROM pg_class c "
                "JOIN pg_namespace n ON n.oid = c.relnamespace "
                "WHERE n.nspname = 'clinic' AND c.relkind = 'r'"
            )
        ).all()
    without_rls = {r[0] for r in rows if not r[1]}
    assert without_rls == set()
    assert {r[0] for r in rows} >= CLINIC_TABLES


def test_ai_service_has_no_privilege_on_clinic_schema(admin_engine: Engine) -> None:
    with admin_engine.connect() as conn:
        usage = conn.execute(text("SELECT has_schema_privilege('ai_service', 'clinic', 'USAGE')")).scalar()
        assert usage is False
        for table in CLINIC_TABLES:
            for privilege in ("SELECT", "INSERT", "UPDATE", "DELETE", "REFERENCES"):
                granted = conn.execute(
                    text("SELECT has_table_privilege('ai_service', :t, :p)"),
                    {"t": f"clinic.{table}", "p": privilege},
                ).scalar()
                # has_table_privilege fails closed when schema USAGE is missing only at query time,
                # so assert the table-level ACL itself as well.
                assert granted is False, f"ai_service has {privilege} on clinic.{table}"


def test_ai_service_cannot_read_clinic_data(
    ai_engine: Engine, two_clinics: tuple[uuid.UUID, uuid.UUID]
) -> None:
    with ai_engine.connect() as conn, pytest.raises(ProgrammingError, match="permission denied"):
        conn.execute(text("SELECT count(*) FROM clinic.patient"))


def test_ai_service_can_use_its_own_schema(
    ai_engine: Engine, two_clinics: tuple[uuid.UUID, uuid.UUID]
) -> None:
    clinic_a, _ = two_clinics
    doc_id = uuid.uuid4()
    with ai_engine.begin() as conn:
        conn.execute(
            text(
                "INSERT INTO ai.kb_document (id, clinic_id, title, filename, mime_type, content_hash) "
                "VALUES (:id, :c, 'Synthetic SOP', 'sop.md', 'text/markdown', :h)"
            ),
            {"id": doc_id, "c": clinic_a, "h": uuid.uuid4().hex},
        )
        embedding = "[" + ",".join(["0.01"] * 1024) + "]"
        conn.execute(
            text(
                "INSERT INTO ai.kb_chunk (document_id, clinic_id, chunk_index, content, embedding) "
                "VALUES (:d, :c, 0, 'Chăm sóc da sau laser: tránh nắng.', CAST(:e AS vector))"
            ),
            {"d": doc_id, "c": clinic_a, "e": embedding},
        )
        hits = conn.execute(
            text(
                "SELECT count(*) FROM ai.kb_chunk "
                "WHERE tsv @@ to_tsquery('simple', 'laser') "
                "AND embedding <=> CAST(:e AS vector) < 1"
            ),
            {"e": embedding},
        ).scalar()
    assert hits == 1


def test_be_app_reads_job_metadata_but_not_kb(be_engine: Engine) -> None:
    with be_engine.connect() as conn:
        assert conn.execute(text("SELECT count(*) FROM ai.job")).scalar() == 0
        assert conn.execute(text("SELECT count(*) FROM ai.run")).scalar() == 0
    with be_engine.connect() as conn, pytest.raises(ProgrammingError, match="permission denied"):
        conn.execute(text("SELECT count(*) FROM ai.kb_chunk"))


def _count_patients(engine: Engine, clinic_id: uuid.UUID | None) -> int:
    with engine.begin() as conn:
        if clinic_id is not None:
            conn.execute(text("SELECT set_config('app.clinic_id', :c, true)"), {"c": str(clinic_id)})
        return int(conn.execute(text("SELECT count(*) FROM clinic.patient")).scalar_one())


def test_rls_isolates_clinics(be_engine: Engine, two_clinics: tuple[uuid.UUID, uuid.UUID]) -> None:
    clinic_a, clinic_b = two_clinics
    assert _count_patients(be_engine, clinic_a) == 1
    assert _count_patients(be_engine, clinic_b) == 1
    assert _count_patients(be_engine, None) == 0  # fail closed without a clinic context
    with be_engine.begin() as conn:
        conn.execute(text("SELECT set_config('app.clinic_id', :c, true)"), {"c": str(clinic_a)})
        visible = conn.execute(text("SELECT DISTINCT clinic_id FROM clinic.patient")).scalars().all()
    assert visible == [clinic_a]


def test_rls_blocks_writing_into_another_clinic(
    be_engine: Engine, two_clinics: tuple[uuid.UUID, uuid.UUID]
) -> None:
    clinic_a, clinic_b = two_clinics
    with be_engine.connect() as conn, pytest.raises(DBAPIError, match="row-level security"):
        conn.execute(text("SELECT set_config('app.clinic_id', :c, true)"), {"c": str(clinic_a)})
        conn.execute(
            text("INSERT INTO clinic.patient (clinic_id, code, full_name) VALUES (:c, 'P999', 'Intruder')"),
            {"c": clinic_b},
        )


def test_be_app_can_write_inside_its_clinic(
    be_engine: Engine, two_clinics: tuple[uuid.UUID, uuid.UUID]
) -> None:
    clinic_a, _ = two_clinics
    with be_engine.begin() as conn:
        conn.execute(text("SELECT set_config('app.clinic_id', :c, true)"), {"c": str(clinic_a)})
        conn.execute(
            text(
                "INSERT INTO clinic.patient (clinic_id, code, full_name) VALUES (:c, 'P002', 'Synthetic Two')"
            ),
            {"c": clinic_a},
        )
        conn.execute(
            text(
                "INSERT INTO clinic.audit_log (clinic_id, actor_type, action, entity_type) "
                "VALUES (:c, 'system', 'patient.create', 'patient')"
            ),
            {"c": clinic_a},
        )


def test_resolve_clinic_works_before_context(
    be_engine: Engine, two_clinics: tuple[uuid.UUID, uuid.UUID]
) -> None:
    clinic_a, _ = two_clinics
    with be_engine.connect() as conn:
        assert conn.execute(text("SELECT clinic.resolve_clinic('clinic-a')")).scalar() == clinic_a
        assert conn.execute(text("SELECT clinic.resolve_clinic('missing')")).scalar() is None
        assert len(conn.execute(text("SELECT * FROM clinic.list_active_clinic_ids()")).all()) >= 2


def test_audit_log_is_append_only(
    be_engine: Engine, admin_engine: Engine, two_clinics: tuple[uuid.UUID, uuid.UUID]
) -> None:
    clinic_a, _ = two_clinics
    with be_engine.connect() as conn, pytest.raises(ProgrammingError, match="permission denied"):
        conn.execute(text("SELECT set_config('app.clinic_id', :c, true)"), {"c": str(clinic_a)})
        conn.execute(text("UPDATE clinic.audit_log SET action = 'tampered'"))
    # Even the owner cannot rewrite history: the trigger refuses.
    with admin_engine.connect() as conn, pytest.raises(DBAPIError, match="append-only"):
        conn.execute(text("DELETE FROM clinic.audit_log"))


def test_composite_foreign_keys_block_cross_clinic_links(
    admin_engine: Engine, two_clinics: tuple[uuid.UUID, uuid.UUID]
) -> None:
    clinic_a, clinic_b = two_clinics
    with admin_engine.connect() as conn:
        patient_b = conn.execute(
            text("SELECT id FROM clinic.patient WHERE clinic_id = :c LIMIT 1"), {"c": clinic_b}
        ).scalar_one()
    with admin_engine.connect() as conn, pytest.raises(IntegrityError, match="foreign key"):
        conn.execute(
            text(
                "INSERT INTO clinic.appointment (clinic_id, patient_id, starts_at) "
                "VALUES (:c, :p, '2026-09-21T09:00:00+07:00')"
            ),
            {"c": clinic_a, "p": patient_b},
        )


def test_birthday_rule_can_never_auto_send(
    admin_engine: Engine, two_clinics: tuple[uuid.UUID, uuid.UUID]
) -> None:
    clinic_a, _ = two_clinics
    with admin_engine.connect() as conn, pytest.raises(IntegrityError, match="check"):
        conn.execute(
            text(
                "INSERT INTO clinic.crm_rule (clinic_id, rule_key, name, trigger, suggested_action, send_mode) "
                "VALUES (:c, 'birthday', 'Sinh nhật', 'birthday', 'Chúc mừng', 'auto_reminder')"
            ),
            {"c": clinic_a},
        )


def test_red_flag_review_item_requires_doctor(
    admin_engine: Engine, two_clinics: tuple[uuid.UUID, uuid.UUID]
) -> None:
    clinic_a, _ = two_clinics
    with admin_engine.connect() as conn, pytest.raises(IntegrityError, match="check"):
        conn.execute(
            text(
                "INSERT INTO clinic.review_item (clinic_id, kind, risk_level, requires_doctor) "
                "VALUES (:c, 'triage_alert', 'red_flag', false)"
            ),
            {"c": clinic_a},
        )


def test_inbound_update_ids_are_deduplicated(
    admin_engine: Engine, two_clinics: tuple[uuid.UUID, uuid.UUID]
) -> None:
    clinic_a, _ = two_clinics
    with admin_engine.begin() as conn:
        conv = conn.execute(
            text(
                "INSERT INTO clinic.conversation (clinic_id, channel, external_ref) "
                "VALUES (:c, 'zalo_bot', 'ref-1') RETURNING id"
            ),
            {"c": clinic_a},
        ).scalar_one()
    insert = text(
        "INSERT INTO clinic.message (clinic_id, conversation_id, channel, direction, sender_type, body, update_id) "
        "VALUES (:c, :v, 'zalo_bot', 'inbound', 'patient', 'xin chào', 'upd-1')"
    )
    with admin_engine.begin() as conn:
        conn.execute(insert, {"c": clinic_a, "v": conv})
    with admin_engine.connect() as conn, pytest.raises(IntegrityError, match="duplicate key"):
        conn.execute(insert, {"c": clinic_a, "v": conv})


def test_downgrade_and_upgrade_round_trip(admin_engine: Engine) -> None:
    command.downgrade(Config(str(AI_INI)), "base")
    command.downgrade(Config(str(API_INI)), "base")
    assert _tables(admin_engine, "clinic") == set()
    assert _tables(admin_engine, "ai") == set()
    command.upgrade(Config(str(API_INI)), "head")
    command.upgrade(Config(str(AI_INI)), "head")
    assert _tables(admin_engine, "clinic") >= CLINIC_TABLES
    assert _tables(admin_engine, "ai") >= AI_TABLES
