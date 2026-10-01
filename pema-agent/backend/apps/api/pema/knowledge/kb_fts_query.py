# ported from: src/knowledge/kb-fts-query.ts
"""Build a SAFE full-text query for ``agent.kb_chunk.tsv`` and run the keyword ranking on it.

The customer's question goes straight in here - it may contain ``-``, ``*``, ``"``, ``(``, ``:``, ``^``,
``'``, ``&``, ``|``, ``!`` which are tsquery/FTS syntax; unquoted, the query raises a syntax error and
the tool dies midway. See ``kb_chunk_store`` (why the ``folded`` column is already diacritics-free).

Forced deviation (SQLite FTS5 ``MATCH`` + ``bm25()`` -> Postgres ``to_tsquery`` + ``ts_rank_cd``):
* the query is built from the same tokens (``[letters digits]+`` of the folded question) each wrapped in
  single quotes, which makes it a literal lexeme for ``to_tsquery`` whatever the character, joined by
  ``|`` (OR, not the AND of ``plainto_tsquery``) for the same reason as the original: AND demands every word
  match, and a natural question with an extra word that is not in the document (e.g. "ship" in "phí ship nội
  thành") would match nothing at all;
* ``ts_rank_cd(..., 1)`` (cover density, divided by 1 + log(document length)) replaces ``bm25()``: neither has
  the IDF part of BM25, so this ranking alone is a little blunter than the original - which is exactly why
  the result is fused with the vector ranking (``kb_search``) by RRF, where the original had a single list;
* the text config is ``simple`` (no stemming, no stop words, no language): Vietnamese has no stemmer in
  Postgres and the folded text is already ASCII;
* two guards the original did not need (SQLite had none of these limits): a token longer than
  ``TU_DAI_TOI_DA`` is not a word and is dropped (``to_tsquery`` rejects a lexeme over 2046 bytes), and at
  most ``SO_TU_TOI_DA`` tokens are used.
"""

from __future__ import annotations

import re
from dataclasses import dataclass
from typing import Final
from uuid import UUID

from sqlalchemy import text
from sqlalchemy.ext.asyncio import AsyncSession

from pema.shared.bo_dau_tieng_viet import bo_dau_tieng_viet

TU_KHOA_RE: Final = re.compile(r"[^\W_]+")
"""A token: letters and digits (``\\p{L}\\p{N}`` of the original; ``\\w`` minus the underscore)."""
TU_DAI_TOI_DA: Final = 100
SO_TU_TOI_DA: Final = 64


def tach_tu_khoa(cau_hoi: str) -> list[str]:
    """Tokens of the folded text - used for BOTH the stored ``folded`` column and the query, so the two sides
    tokenise identically (the role the ``unicode61`` tokenizer played in the original)."""
    return TU_KHOA_RE.findall(bo_dau_tieng_viet(cau_hoi))


def dung_truy_van_fts(cau_hoi: str) -> str:
    """``""`` when the question has no usable WORD left (only punctuation/emoji) - the caller must check for
    the empty string before running the query, because an empty tsquery matches nothing and Postgres only
    emits a NOTICE."""
    tu_khoa = [t for t in tach_tu_khoa(cau_hoi) if len(t) <= TU_DAI_TOI_DA][:SO_TU_TOI_DA]
    if not tu_khoa:
        return ""
    return " | ".join(f"'{tu}'" for tu in tu_khoa)


@dataclass(frozen=True, slots=True)
class KetQuaFts:
    chunk_id: int


async def tim_theo_tu_khoa(
    session: AsyncSession,
    clinic_id: UUID,
    cau_hoi: str,
    source_ids: list[str],
    so_luong: int,
) -> list[KetQuaFts]:
    """Search by keyword, only in the ``source_ids`` passed in - filtered RIGHT IN THE WHERE, not take the top
    and filter afterwards: take the top 50 then filter down to a few sources and the right result, sitting
    beyond rank 50, is lost.

    ``so_luong`` HERE is the LIMIT of the SQL rows - NOT the final number of chunks given to the model. The
    caller (``kb_search``) deliberately passes a number LARGER than the chunks it needs to leave room for
    dedup AFTER: deduplicating after a LIMIT of exactly the needed count comes up short (two duplicate chunks
    take 2 of the few slots and after the dedup one slot is lost instead of being refilled with another
    chunk) - this function does not know that, it runs exactly the LIMIT it is given."""
    if not source_ids:
        return []

    match_query = dung_truy_van_fts(cau_hoi)
    if not match_query:
        return []

    rows = (
        await session.execute(
            text(
                "SELECT c.id AS chunk_id FROM agent.kb_chunk c "
                "WHERE c.clinic_id = :c AND c.source_id = ANY(:ids) "
                "AND c.tsv @@ to_tsquery('simple', :q) "
                "ORDER BY ts_rank_cd(c.tsv, to_tsquery('simple', :q), 1) DESC, c.id "
                "LIMIT :n"
            ),
            {"c": clinic_id, "ids": source_ids, "q": match_query, "n": so_luong},
        )
    ).all()
    return [KetQuaFts(chunk_id=int(r[0])) for r in rows]
