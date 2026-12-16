# ported from: src/conversation/contact-store.ts, src/zalo/incoming-message-router.ts (group names)
"""The address book the plugin collects by itself: everyone who wrote to an account (even people the account
does not answer, so the admin sees who tried) and the names of the groups a personal account is in.

Kept in the store: ``contact:<account>:<user>`` and ``group:<account>:<thread>``. Deleting a contact
touches nothing else; when the person writes again the row comes back, counted from one.

Known limit: a listing reads at most ``MAX_LIST`` records of the storage, so a book past that size shows only
its first ``MAX_LIST`` entries in key order (sorting and search happen after).
"""

from __future__ import annotations

from collections.abc import Collection, Mapping
from datetime import datetime
from typing import Any, Final, cast

from pydantic import BaseModel

from .store import Store

from .models import ContactOut, GroupOut

CONTACT: Final = "contact:"
GROUP: Final = "group:"


class _Contact(BaseModel):
    display_name: str = ""
    first_seen: datetime
    last_seen: datetime
    message_count: int = 0


def _prefix(kind: str, account_id: str | None) -> str:
    return kind if not account_id else f"{kind}{account_id}:"


def _split(key: str, kind: str) -> tuple[str, str]:
    account_id, _, item = key.removeprefix(kind).partition(":")
    return account_id, item


class ContactBook:
    def __init__(self, storage: Store) -> None:
        self._storage = storage

    async def record(self, account_id: str, user_id: str, display_name: str, now: datetime) -> None:
        """One message heard from this person; a blank name keeps the one already known."""
        if not user_id:
            return
        key = f"{CONTACT}{account_id}:{user_id}"
        found = await self._storage.get(key)
        if isinstance(found, Mapping):
            contact = _Contact.model_validate(found)
            contact.last_seen = now
            contact.message_count += 1
            contact.display_name = display_name or contact.display_name
        else:
            contact = _Contact(display_name=display_name, first_seen=now, last_seen=now, message_count=1)
        await self._storage.put(key, contact.model_dump(mode="json"))

    async def delete(self, account_id: str, user_id: str) -> bool:
        return await self._storage.delete(f"{CONTACT}{account_id}:{user_id}")

    async def names(self, account_id: str, user_ids: Collection[str]) -> dict[str, str]:
        """The known display names of these people (one read of the account's book); people without a name or
        not in the book are left out."""
        wanted = set(user_ids)
        found: dict[str, str] = {}
        for key, value in await self._storage.list(_prefix(CONTACT, account_id)):
            _, user_id = _split(key, CONTACT)
            if user_id not in wanted:
                continue
            name = _Contact.model_validate(value).display_name
            if name:
                found[user_id] = name
        return found

    async def list(
        self, *, account_id: str | None = None, query: str = "", limit: int = 50, offset: int = 0
    ) -> list[ContactOut]:
        """Most recently heard first; ``query`` matches the name or the id, ignoring case."""
        needle = query.strip().casefold()
        found: list[ContactOut] = []
        for key, value in await self._storage.list(_prefix(CONTACT, account_id)):
            owner, user_id = _split(key, CONTACT)
            contact = _Contact.model_validate(value)
            if needle and needle not in contact.display_name.casefold() and needle not in user_id.casefold():
                continue
            found.append(ContactOut(account_id=owner, user_id=user_id, **contact.model_dump()))
        found.sort(key=lambda c: c.last_seen, reverse=True)
        return found[offset : offset + limit]


def _parse_group_record(value: Any) -> tuple[str, str, bool]:
    if isinstance(value, str):
        return (value, "", False)
    if isinstance(value, Mapping):
        record = cast(Mapping[str, Any], value)
        return (
            str(record.get("name") or ""),
            str(record.get("description") or ""),
            bool(record.get("report_enabled", False)),
        )
    return ("", "", False)


class GroupNames:
    def __init__(self, storage: Store) -> None:
        self._storage = storage

    async def get(self, account_id: str, thread_id: str) -> str | None:
        value = await self._storage.get(f"{GROUP}{account_id}:{thread_id}")
        name, _, _ = _parse_group_record(value)
        return name if name else None

    async def set(
        self, account_id: str, thread_id: str, name: str, *, description_hint: str = ""
    ) -> None:
        key = f"{GROUP}{account_id}:{thread_id}"
        existing = await self._storage.get(key)
        existing_name, existing_desc, existing_enabled = _parse_group_record(existing)
        final_name = name.strip() or existing_name
        hint = description_hint.strip()
        final_desc = existing_desc if existing_desc else (hint[:500] if hint else "")
        await self._storage.put(
            key,
            {
                "name": final_name,
                "description": final_desc,
                "report_enabled": existing_enabled,
            },
        )

    async def update_meta(
        self,
        account_id: str,
        thread_id: str,
        *,
        description: str | None = None,
        report_enabled: bool | None = None,
    ) -> GroupOut | None:
        key = f"{GROUP}{account_id}:{thread_id}"
        existing = await self._storage.get(key)
        if existing is None:
            return None
        name, existing_desc, existing_enabled = _parse_group_record(existing)
        final_desc = description.strip()[:500] if description is not None else existing_desc
        final_enabled = report_enabled if report_enabled is not None else existing_enabled
        await self._storage.put(
            key,
            {
                "name": name,
                "description": final_desc,
                "report_enabled": final_enabled,
            },
        )
        return GroupOut(
            account_id=account_id,
            thread_id=thread_id,
            name=name,
            description=final_desc,
            report_enabled=final_enabled,
        )

    async def list(self, account_id: str | None = None, *, report_only: bool = False) -> list[GroupOut]:
        out: list[GroupOut] = []
        for key, value in await self._storage.list(_prefix(GROUP, account_id)):
            owner, thread_id = _split(key, GROUP)
            name, description, report_enabled = _parse_group_record(value)
            if report_only and not report_enabled:
                continue
            out.append(
                GroupOut(
                    account_id=owner,
                    thread_id=thread_id,
                    name=name,
                    description=description,
                    report_enabled=report_enabled,
                )
            )
        out.sort(key=lambda g: (0 if g.name else 1, g.name.casefold(), g.thread_id))
        return out


def group_name(info: Mapping[str, Any], thread_id: str) -> str | None:
    """The name in a zca-js ``getGroupInfo`` answer (``gridInfoMap[<id>].name``)."""
    grid = info.get("gridInfoMap")
    entry = cast(Mapping[str, Any], grid).get(thread_id) if isinstance(grid, Mapping) else None
    name = cast(Mapping[str, Any], entry).get("name") if isinstance(entry, Mapping) else None
    name = name or info.get("name")
    return (name.strip() or None) if isinstance(name, str) else None
