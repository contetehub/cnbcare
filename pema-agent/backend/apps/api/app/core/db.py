"""Async database access. Every request/action runs in one transaction that first pins the clinic.

``Database.session(clinic_id)`` opens a transaction and calls
``set_config('app.clinic_id', <uuid>, true)`` so row level security (see migration 0001) only
exposes that clinic's rows. The transaction commits when the block exits normally and rolls back on
any exception, so an action's changes and its audit row are atomic.
"""

from __future__ import annotations

import asyncio
import sys
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from uuid import UUID

from sqlalchemy import text
from sqlalchemy.ext.asyncio import AsyncEngine, AsyncSession, async_sessionmaker, create_async_engine

if sys.platform == "win32":
    # psycopg's async mode cannot run on the default Proactor loop; Linux (the target) is unaffected.
    asyncio.set_event_loop_policy(asyncio.WindowsSelectorEventLoopPolicy())


class Database:
    def __init__(self, url: str, *, pool_size: int = 5) -> None:
        self._engine: AsyncEngine = create_async_engine(url, pool_size=pool_size, pool_pre_ping=True)
        self._maker = async_sessionmaker(self._engine, expire_on_commit=False)

    @asynccontextmanager
    async def session(self, clinic_id: UUID) -> AsyncIterator[AsyncSession]:
        """Transaction scoped to one clinic (RLS). Commits on success, rolls back on error."""
        async with self._maker() as session, session.begin():
            await session.execute(
                text("SELECT set_config('app.clinic_id', :cid, true)"), {"cid": str(clinic_id)}
            )
            yield session

    async def resolve_clinic(self, slug: str) -> UUID | None:
        """Slug to clinic id through the SECURITY DEFINER lookup (no clinic is pinned yet)."""
        async with self._maker() as session, session.begin():
            value = (await session.execute(text("SELECT clinic.resolve_clinic(:s)"), {"s": slug})).scalar()
        return value if isinstance(value, UUID) else None

    async def dispose(self) -> None:
        await self._engine.dispose()
