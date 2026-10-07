"""channels are always on (package Z, step Z1).

Source: ``recipes/Z/01-Z1-channels-always-on.md`` and ``docs/PLAN-AI01-Z.md`` (owner decision 2026-10-07: no
process flag and no "Bật kênh" switch gate the Zalo personal account, the Zalo Bot or the Zalo OA).
Single tenant: no row level security, ``clinic_id`` is the installation id.

``clinic.channel_setting.enabled`` is not read by any code since this step: it stays as a column (the future
channel management table will use it) and is commented as such. This revision

* turns its default to ``true`` (a row created later starts on), and
* sets every existing row to ``true`` (the old default was ``false``, so a clinic that never touched the page
  would otherwise carry a meaningless ``false``).

The kill switch, the caps, the send windows and the gaps of the same table are not touched.

Downgrade: restores the default ``false`` and the old column comment. Rows keep whatever ``enabled`` holds
(the step cannot know which rows were switched on by hand before the upgrade); the downgrade target is
``o3_0010_notifications``. The code of the older revision reads ``enabled`` again, so after a downgrade of the
application the channel page must be used to switch a channel on.

Revision ID: z1_0010_channels_on
Revises: o3_0010_notifications
"""

from __future__ import annotations

import sqlalchemy as sa
from alembic import op

revision = "z1_0010_channels_on"
down_revision = "o3_0010_notifications"
branch_labels = None
depends_on = None


def _sql(statement: str) -> None:
    op.execute(sa.text(statement))


def upgrade() -> None:
    _sql("ALTER TABLE clinic.channel_setting ALTER COLUMN enabled SET DEFAULT true")
    _sql("UPDATE clinic.channel_setting SET enabled = true WHERE enabled IS DISTINCT FROM true")
    _sql(
        "COMMENT ON COLUMN clinic.channel_setting.enabled IS "
        "'Not read since Z1 (channels are always on); kept for the future channel management table.'"
    )


def downgrade() -> None:
    _sql("ALTER TABLE clinic.channel_setting ALTER COLUMN enabled SET DEFAULT false")
    _sql("COMMENT ON COLUMN clinic.channel_setting.enabled IS NULL")
