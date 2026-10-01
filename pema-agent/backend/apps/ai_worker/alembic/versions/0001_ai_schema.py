"""ai schema: knowledge base (documents, chunks + vectors), jobs, runs.

Owned by the AI worker. Holds clinic procedure text and run metadata only; never patient data and
never an FK into ``clinic.*`` (``ai_service`` has no privilege there). ``clinic_id`` is a logical
tenant key carried on every row. ``be_app`` may read job/run metadata for the admin logs screen.

Revision ID: 0001_ai_schema
"""

from __future__ import annotations

import os

import sqlalchemy as sa
from alembic import op

revision = "0001_ai_schema"
down_revision = None
branch_labels = None
depends_on = None

EMBEDDING_DIM = 1024  # bge-m3
AI_TABLES = ("kb_document", "kb_chunk", "job", "run")


def _sql(statement: str) -> None:
    op.execute(sa.text(statement))


def _ensure_roles() -> None:
    # Same idempotent block as the clinic migration: either service may be migrated first.
    for role in ("be_app", "ai_service"):
        _sql(
            "DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '" + role + "') "
            "THEN CREATE ROLE " + role + " NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS; "
            "END IF; END $$"
        )
    for role, env_name in (("be_app", "PEMA_BE_APP_PASSWORD"), ("ai_service", "PEMA_AI_SERVICE_PASSWORD")):
        secret = os.environ.get(env_name)
        if not secret:
            continue
        op.execute(sa.text("SELECT set_config('pema.role_secret', :s, true)").bindparams(s=secret))
        _sql(
            "DO $$ BEGIN EXECUTE format('ALTER ROLE " + role + " LOGIN PASSWORD %L', "
            "current_setting('pema.role_secret')); END $$"
        )
        _sql("SELECT set_config('pema.role_secret', '', true)")


def upgrade() -> None:
    _ensure_roles()
    _sql("CREATE EXTENSION IF NOT EXISTS vector")
    _sql("CREATE SCHEMA ai")
    _sql("REVOKE ALL ON SCHEMA ai FROM PUBLIC")

    _sql("""
        CREATE TABLE ai.kb_document (
            id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
            clinic_id uuid NOT NULL,
            title text NOT NULL,
            filename text NOT NULL,
            mime_type text NOT NULL,
            content_hash text NOT NULL,
            status text NOT NULL DEFAULT 'pending'
                CHECK (status IN ('pending', 'indexing', 'ready', 'failed')),
            version integer NOT NULL DEFAULT 1,
            approved_by_clinical_owner boolean NOT NULL DEFAULT false,
            created_by_ref text,
            error_code text,
            created_at timestamptz NOT NULL DEFAULT now(),
            updated_at timestamptz NOT NULL DEFAULT now(),
            UNIQUE (clinic_id, content_hash)
        )""")
    _sql(f"""
        CREATE TABLE ai.kb_chunk (
            id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
            document_id uuid NOT NULL REFERENCES ai.kb_document (id) ON DELETE CASCADE,
            clinic_id uuid NOT NULL,
            chunk_index integer NOT NULL CHECK (chunk_index >= 0),
            content text NOT NULL,
            token_count integer,
            metadata jsonb NOT NULL DEFAULT '{{}}'::jsonb,
            embedding vector({EMBEDDING_DIM}),
            tsv tsvector GENERATED ALWAYS AS (to_tsvector('simple', content)) STORED,
            UNIQUE (document_id, chunk_index)
        )""")
    _sql("CREATE INDEX kb_chunk_clinic_idx ON ai.kb_chunk (clinic_id)")
    _sql("CREATE INDEX kb_chunk_tsv_idx ON ai.kb_chunk USING gin (tsv)")
    _sql("CREATE INDEX kb_chunk_embedding_idx ON ai.kb_chunk USING hnsw (embedding vector_cosine_ops)")

    _sql("""
        CREATE TABLE ai.job (
            job_id uuid PRIMARY KEY,
            clinic_id uuid NOT NULL,
            patient_ref text NOT NULL,
            conversation_ref text NOT NULL,
            flow text NOT NULL CHECK (flow IN ('intake', 'followup', 'triage')),
            status text NOT NULL DEFAULT 'queued'
                CHECK (status IN ('queued', 'running', 'done', 'failed', 'expired')),
            payload jsonb NOT NULL,
            deadline timestamptz NOT NULL,
            attempts integer NOT NULL DEFAULT 0,
            error_code text,
            enqueued_at timestamptz,
            started_at timestamptz,
            finished_at timestamptz,
            created_at timestamptz NOT NULL DEFAULT now()
        )""")
    _sql("CREATE INDEX job_status_idx ON ai.job (status, deadline)")
    _sql("CREATE INDEX job_clinic_idx ON ai.job (clinic_id, created_at DESC)")

    _sql("""
        CREATE TABLE ai.run (
            id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
            job_id uuid NOT NULL REFERENCES ai.job (job_id),
            clinic_id uuid NOT NULL,
            flow text NOT NULL CHECK (flow IN ('intake', 'followup', 'triage')),
            model text,
            prompt_version text,
            status text NOT NULL DEFAULT 'running',
            started_at timestamptz,
            finished_at timestamptz,
            latency_ms integer,
            input_tokens integer,
            output_tokens integer,
            red_flag boolean NOT NULL DEFAULT false,
            sources jsonb NOT NULL DEFAULT '[]'::jsonb,
            result_summary jsonb,
            error_code text,
            review_item_id uuid,
            created_at timestamptz NOT NULL DEFAULT now()
        )""")
    _sql("CREATE INDEX run_job_idx ON ai.run (job_id)")
    _sql("CREATE INDEX run_clinic_idx ON ai.run (clinic_id, created_at DESC)")

    _sql("GRANT USAGE ON SCHEMA ai TO ai_service")
    for table in AI_TABLES:
        _sql(f"GRANT SELECT, INSERT, UPDATE, DELETE ON ai.{table} TO ai_service")
    _sql("GRANT USAGE ON ALL SEQUENCES IN SCHEMA ai TO ai_service")
    _sql("ALTER DEFAULT PRIVILEGES IN SCHEMA ai GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO ai_service")
    # Read-only metadata for the BE admin logs and queue-lag monitoring. No KB content.
    _sql("GRANT USAGE ON SCHEMA ai TO be_app")
    _sql("GRANT SELECT ON ai.job, ai.run TO be_app")


def downgrade() -> None:
    _sql("DROP SCHEMA IF EXISTS ai CASCADE")
