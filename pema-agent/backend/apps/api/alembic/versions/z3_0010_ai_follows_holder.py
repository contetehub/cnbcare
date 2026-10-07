"""Package Z, step Z3: the AI follows the holder of a conversation.

Source: ``recipes/Z/03-Z3-handback-to-ai.md`` and ``docs/PLAN-AI01-Z.md`` section 1 (decision 3), section 2 (row
"O2 assignment"). Single tenant: no row level security, ``clinic_id`` is the installation id.

* No new column and no new flag: "the AI may answer this conversation" is ``agent.threads.bot_enabled`` of the
  conversation's thread (the zalo-agent per-thread switch), now also written by the assignment actions.
* Data: a conversation somebody holds today must have its AI paused from now on (a claim did not touch the
  switch before). The thread rows of every held conversation are switched off; the thread of a conversation is
  found through ``clinic.conversation.account_id`` or, for a legacy row without one, through the customer
  accounts of the channel that carry the thread id.
* ``clinic_agent.notify_inbound_held(account_id, thread_id)``: when a customer writes while the AI is paused the
  holder gets a notice (the team group when nobody holds), at most one per conversation every five minutes.
  A SECURITY DEFINER function because the worker role has no privilege on ``clinic.*``; both runtime roles may
  execute it. The payload is the fixed shape of ``NotificationPayload`` with the short code, the identity
  label and a template sentence: no name, no number, no message text.

Downgrade: drops the function. The switches that the upgrade turned off stay off (the earlier schema cannot tell
which ones were on before, and an AI that stays quiet is the safe side); the downgrade target is
``o3_0010_notifications``.

Revision ID: z3_0010_ai_follows_holder
Revises: o3_0010_notifications
"""

from __future__ import annotations

import sqlalchemy as sa
from alembic import op

revision = "z3_0010_ai_follows_holder"
down_revision = "o3_0010_notifications"
branch_labels = None
depends_on = None

FUNCTION = "clinic_agent.notify_inbound_held(text, text)"
SIGNATURE = "clinic_agent.notify_inbound_held(p_account_id text, p_thread_id text)"
NOTICE_GAP = "5 minutes"


def _sql(statement: str) -> None:
    op.execute(sa.text(statement))


def upgrade() -> None:
    _sql("""
        UPDATE agent.threads t SET bot_enabled = false
          FROM clinic.conversation c
         WHERE c.assigned_user_id IS NOT NULL AND t.bot_enabled
           AND t.clinic_id = c.clinic_id AND t.thread_id = c.external_ref
           AND (t.account_id = c.account_id
                OR (c.account_id IS NULL AND EXISTS (
                    SELECT 1 FROM agent.accounts a
                     WHERE a.clinic_id = t.clinic_id AND a.id = t.account_id
                       AND a.channel = c.channel AND a.purpose = 'customer')))""")
    _sql(f"""
        CREATE FUNCTION {SIGNATURE}
        RETURNS integer
        LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, clinic, agent, ctx, pg_temp AS $$
        DECLARE
            v_clinic uuid := ctx.the_clinic_id();
            v_conv uuid;
            v_holder uuid;
            v_label text;
            v_active boolean;
            v_code text;
            v_payload jsonb;
        BEGIN
            IF v_clinic IS NULL THEN RAISE EXCEPTION 'no clinic context'; END IF;

            SELECT c.id, c.assigned_user_id, a.label INTO v_conv, v_holder, v_label
              FROM clinic.conversation c
              JOIN agent.accounts a ON a.clinic_id = c.clinic_id AND a.id = p_account_id
                                   AND a.channel = c.channel AND a.purpose = 'customer'
             WHERE c.clinic_id = v_clinic AND c.external_ref = p_thread_id
               AND (c.account_id = p_account_id OR c.account_id IS NULL)
             ORDER BY (c.account_id IS NOT NULL) DESC, c.id
             LIMIT 1;
            IF v_conv IS NULL THEN RETURN 0; END IF;

            -- a thread that does not exist yet has no switch: the AI answers it exactly when nobody holds it
            SELECT CASE WHEN count(t.thread_id) = 0 THEN v_holder IS NULL ELSE bool_and(t.bot_enabled) END
              INTO v_active
              FROM agent.threads t
             WHERE t.clinic_id = v_clinic AND t.account_id = p_account_id AND t.thread_id = p_thread_id;
            IF v_active THEN RETURN 0; END IF;

            IF EXISTS (SELECT 1 FROM clinic.notification_outbox o
                        WHERE o.clinic_id = v_clinic AND o.conversation_id = v_conv
                          AND o.kind = 'inbound.held'
                          AND o.created_at > now() - interval '{NOTICE_GAP}') THEN
                RETURN 0;
            END IF;

            v_code := '#' || upper(substr(replace(v_conv::text, '-', ''), 1, 4));
            v_payload := jsonb_build_object(
                'event', 'inbound_held',
                'short_code', v_code,
                'identity_label', to_jsonb(left(v_label, 100)),
                'urgency', 'normal',
                'summary', 'Khách nhắn thêm ở hội thoại ' || v_code || ', trợ lý đang tạm dừng',
                'deep_link', '/inbox?conversation=' || v_conv::text,
                'from_user_id', NULL::uuid,
                'to_user_id', to_jsonb(v_holder));

            INSERT INTO clinic.notification_outbox
                   (clinic_id, kind, recipient_kind, recipient_user_id, conversation_id, payload, state)
            VALUES (v_clinic, 'inbound.held',
                    CASE WHEN v_holder IS NULL THEN 'team_group' ELSE 'user' END,
                    v_holder, v_conv, v_payload, 'pending');
            RETURN 1;
        END $$""")
    _sql(f"REVOKE ALL ON FUNCTION {FUNCTION} FROM PUBLIC")
    _sql(f"GRANT EXECUTE ON FUNCTION {FUNCTION} TO agent_worker, be_app")


def downgrade() -> None:
    _sql(f"DROP FUNCTION IF EXISTS {FUNCTION}")
