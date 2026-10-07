"""Who talks in a conversation, the AI or a person (package Z, step Z3). New module, no zalo-agent original.

There is ONE switch and it is not new: ``agent.threads.bot_enabled`` of the conversation's thread, the field
the zalo-agent per-thread switch (``/admin/threads``) has always set and that both inbound routers already
read (``should_respond`` records the message but runs no turn when it is false). This module is the bridge
between a ``clinic.conversation`` and that row:

* the conversation knows the identity (``account_id``, from package O1) and the thread id (``external_ref``);
  the thread row is keyed by (account, thread id). For a legacy conversation with no ``account_id`` the thread
  rows of the customer accounts of the same channel that carry the thread id are taken (the proof the O1
  backfill uses); there may be several, and then all of them move together;
* ``set_ai_active`` writes the switch IN THE CALLER'S TRANSACTION. The assignment actions call it from
  ``apply_assignment``, so the holder, the history row and the switch commit or roll back together: there is
  no window in which a person holds a conversation and the AI is still on (and no compensating action to
  write). It stays inside ``pema.clinic.actions`` as plain SQL on the shared database, like the reads of
  ``agent.accounts`` next to it; nothing from the channel or conversation packages is imported;
* ``ai_active_of`` reads it for the Inbox (``ConversationSummary.ai_active``), one query for a page. A
  conversation whose thread does not exist yet (nothing was received through an identity) has no switch: the
  AI may answer it exactly when nobody holds it.

When a person claims a conversation whose thread row does not exist yet but whose identity is known, the row
is created with the AI off, so the first message of the customer is not answered either.
"""

from __future__ import annotations

from collections.abc import Collection
from uuid import UUID

from sqlalchemy import bindparam, text
from sqlalchemy.ext.asyncio import AsyncSession

from pema.clinic.models import Conversation

# The thread rows of a conversation ``c`` (alias ``t``): the identity of the conversation, or, when it has
# none, every customer account of the channel that has a thread with this id.
THREAD_OF_CONVERSATION = """
    t.clinic_id = c.clinic_id AND t.thread_id = c.external_ref AND (
        t.account_id = c.account_id
        OR (c.account_id IS NULL AND EXISTS (
            SELECT 1 FROM agent.accounts a
             WHERE a.clinic_id = t.clinic_id AND a.id = t.account_id
               AND a.channel = c.channel AND a.purpose = 'customer')))
"""
_PLACEHOLDER = "__THREAD_OF_CONVERSATION__"

_CREATE_PAUSED = text(
    """
    INSERT INTO agent.threads (clinic_id, account_id, thread_id, thread_type, bot_enabled)
    SELECT c.clinic_id, c.account_id, c.external_ref, 0, false
      FROM clinic.conversation c
     WHERE c.id = :conversation_id AND c.clinic_id = :clinic_id AND c.account_id IS NOT NULL
       AND NOT EXISTS (SELECT 1 FROM agent.threads t WHERE __THREAD_OF_CONVERSATION__)
    ON CONFLICT (clinic_id, account_id, thread_id) DO NOTHING
    """.replace(_PLACEHOLDER, THREAD_OF_CONVERSATION)
)

_SWITCH = text(
    """
    UPDATE agent.threads t SET bot_enabled = :active
      FROM clinic.conversation c
     WHERE c.id = :conversation_id AND c.clinic_id = :clinic_id AND __THREAD_OF_CONVERSATION__
       AND t.bot_enabled IS DISTINCT FROM :active
    """.replace(_PLACEHOLDER, THREAD_OF_CONVERSATION)
)

_READ = text(
    """
    SELECT c.id AS conversation_id,
           CASE WHEN count(t.thread_id) = 0 THEN c.assigned_user_id IS NULL
                ELSE bool_and(t.bot_enabled) END AS ai_active
      FROM clinic.conversation c
      LEFT JOIN agent.threads t ON __THREAD_OF_CONVERSATION__
     WHERE c.clinic_id = :clinic_id AND c.id IN :ids
     GROUP BY c.id, c.assigned_user_id
    """.replace(_PLACEHOLDER, THREAD_OF_CONVERSATION)
).bindparams(bindparam("ids", expanding=True))


async def set_ai_active(session: AsyncSession, conv: Conversation, *, active: bool) -> None:
    """Switch the AI on or off for ``conv`` in the caller's transaction (idempotent: a thread already in that
    state is not written). Pausing also creates the thread row when the identity is known and it is
    missing."""
    params = {"conversation_id": conv.id, "clinic_id": conv.clinic_id, "active": active}
    if not active:
        await session.execute(_CREATE_PAUSED, {k: v for k, v in params.items() if k != "active"})
    await session.execute(_SWITCH, params)


async def ai_active_of(
    session: AsyncSession, clinic_id: UUID, conversation_ids: Collection[UUID]
) -> dict[UUID, bool]:
    """``{conversation id: the AI may answer it}`` for the given conversations, in one query."""
    if not conversation_ids:
        return {}
    rows = await session.execute(_READ, {"clinic_id": clinic_id, "ids": list(conversation_ids)})
    return {row.conversation_id: bool(row.ai_active) for row in rows.all()}


__all__ = ["THREAD_OF_CONVERSATION", "ai_active_of", "set_ai_active"]
