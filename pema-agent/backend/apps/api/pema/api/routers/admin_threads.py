"""Threads, messages, contacts and memories (package D2 implements).

Port of thread-routes.ts, contact-routes.ts and memory-routes.ts. ``history`` content is staff-only and
lives in ``agent.history``; it is not the Inbox of record (``/conversations`` is).
"""

from __future__ import annotations

from fastapi import Query, status

from pema.api.deps import Limit, Offset, admin_router, not_implemented
from pema_contracts.admin_agent import ThreadUpdate
from pema_contracts.conversation import ContactRow, MemoryFact, StoredMessage, ThreadRow

router = admin_router("threads", "admin-threads")
contacts_router = admin_router("contacts", "admin-threads")
memories_router = admin_router("memories", "admin-threads")


@router.get("", response_model=list[ThreadRow], summary="Threads of one or all accounts")
async def list_threads(
    account_id: str | None = None,
    q: str = Query(default="", max_length=120),
    limit: Limit = 50,
    offset: Offset = 0,
) -> list[ThreadRow]:
    not_implemented()


@router.get(
    "/{account_id}/{thread_id}/messages",
    response_model=list[StoredMessage],
    summary="History of a thread, keyset-paged by id",
)
async def list_thread_messages(
    account_id: str,
    thread_id: str,
    before_id: int | None = None,
    limit: Limit = 50,
) -> list[StoredMessage]:
    not_implemented()


@router.patch(
    "/{account_id}/{thread_id}", response_model=ThreadRow, summary="Rename or switch the bot on/off"
)
async def update_thread(account_id: str, thread_id: str, body: ThreadUpdate) -> ThreadRow:
    not_implemented()


@router.delete(
    "/{account_id}/{thread_id}/summary",
    status_code=status.HTTP_204_NO_CONTENT,
    summary="Clear the rolling summary",
)
async def clear_thread_summary(account_id: str, thread_id: str) -> None:
    not_implemented()


@router.delete(
    "/{account_id}/{thread_id}/history",
    status_code=status.HTTP_204_NO_CONTENT,
    summary="Wipe history, summary and media (bumps the context epoch)",
)
async def wipe_thread_history(account_id: str, thread_id: str) -> None:
    not_implemented()


@router.delete(
    "/{account_id}/{thread_id}", status_code=status.HTTP_204_NO_CONTENT, summary="Delete the thread entirely"
)
async def delete_thread(account_id: str, thread_id: str) -> None:
    not_implemented()


@contacts_router.get("", response_model=list[ContactRow], summary="Contacts")
async def list_contacts(
    account_id: str | None = None,
    q: str = Query(default="", max_length=120),
    limit: Limit = 50,
    offset: Offset = 0,
) -> list[ContactRow]:
    not_implemented()


@contacts_router.delete(
    "/{account_id}/{user_id}", status_code=status.HTTP_204_NO_CONTENT, summary="Delete a contact"
)
async def delete_contact(account_id: str, user_id: str) -> None:
    not_implemented()


@memories_router.get("", response_model=list[MemoryFact], summary="Durable memory facts")
async def list_memories(
    account_id: str | None = None,
    q: str = Query(default="", max_length=120),
    limit: Limit = 50,
    offset: Offset = 0,
) -> list[MemoryFact]:
    not_implemented()


@memories_router.delete(
    "/{account_id}/{fact_id}", status_code=status.HTTP_204_NO_CONTENT, summary="Delete a memory fact"
)
async def delete_memory(account_id: str, fact_id: int) -> None:
    not_implemented()
