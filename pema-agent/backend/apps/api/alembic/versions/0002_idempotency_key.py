"""idempotency keys for mutating endpoints (package B1).

A request carrying ``Idempotency-Key`` stores its (operation, key, body hash) and the response here;
a repeat with the same body replays the stored response, a repeat with another body is rejected
(``duplicate_request``). One row per clinic/operation/key. Same RLS pattern as migration 0001.

Revision ID: 0002_idempotency_key
"""

from __future__ import annotations

import sqlalchemy as sa
from alembic import op

revision = "0002_idempotency_key"
down_revision = "0001_clinic_schema"
branch_labels = None
depends_on = None


def _sql(statement: str) -> None:
    op.execute(sa.text(statement))


def upgrade() -> None:
    _sql("""
        CREATE TABLE clinic.idempotency_key (
            clinic_id uuid NOT NULL REFERENCES clinic.clinic (id),
            operation text NOT NULL,
            key text NOT NULL,
            request_hash text NOT NULL,
            response jsonb NOT NULL,
            created_at timestamptz NOT NULL DEFAULT now(),
            PRIMARY KEY (clinic_id, operation, key)
        )""")
    _sql("CREATE INDEX idempotency_key_created_idx ON clinic.idempotency_key (created_at)")
    _sql("ALTER TABLE clinic.idempotency_key ENABLE ROW LEVEL SECURITY")
    _sql(
        "CREATE POLICY clinic_isolation ON clinic.idempotency_key "
        "USING (clinic_id = clinic.current_clinic_id()) "
        "WITH CHECK (clinic_id = clinic.current_clinic_id())"
    )
    _sql("GRANT SELECT, INSERT, UPDATE, DELETE ON clinic.idempotency_key TO be_app")


def downgrade() -> None:
    _sql("DROP TABLE IF EXISTS clinic.idempotency_key")
