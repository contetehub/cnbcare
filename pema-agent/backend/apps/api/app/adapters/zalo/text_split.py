"""Split long outbound text into parts that fit the channel limit (Zalo: 2000 characters)."""

from __future__ import annotations

import re

_SENTENCE_END = re.compile(r"(?<=[.!?;])\s+")


def _hard_cut(piece: str, limit: int) -> list[str]:
    """Last resort for a single token longer than ``limit``."""
    return [piece[i : i + limit] for i in range(0, len(piece), limit)]


def _split_words(text: str, limit: int) -> list[str]:
    parts: list[str] = []
    current = ""
    for word in text.split(" "):
        if len(word) > limit:
            if current:
                parts.append(current)
                current = ""
            parts.extend(_hard_cut(word, limit))
            continue
        candidate = word if not current else f"{current} {word}"
        if len(candidate) <= limit:
            current = candidate
        else:
            parts.append(current)
            current = word
    if current:
        parts.append(current)
    return parts


def _split_block(block: str, limit: int) -> list[str]:
    """Split one line/paragraph: by sentence first, then by word, then by hard cut."""
    if len(block) <= limit:
        return [block]
    parts: list[str] = []
    current = ""
    for sentence in _SENTENCE_END.split(block):
        units = [sentence] if len(sentence) <= limit else _split_words(sentence, limit)
        for unit in units:
            candidate = unit if not current else f"{current} {unit}"
            if len(candidate) <= limit:
                current = candidate
            else:
                parts.append(current)
                current = unit
    if current:
        parts.append(current)
    return parts


def split_text(text: str, limit: int = 2000) -> list[str]:
    """Return non-empty parts, each at most ``limit`` characters, in order.

    Prefers paragraph/line boundaries, then sentence ends, then spaces, then a hard cut for a single
    token longer than the limit. Surrounding whitespace of the whole text is trimmed.
    """
    if limit < 1:
        raise ValueError("limit must be positive")
    cleaned = text.strip()
    if not cleaned:
        return []
    if len(cleaned) <= limit:
        return [cleaned]

    blocks = [line.strip() for line in cleaned.split("\n") if line.strip()]
    parts: list[str] = []
    current = ""
    for block in blocks:
        for piece in _split_block(block, limit):
            candidate = piece if not current else f"{current}\n{piece}"
            if len(candidate) <= limit:
                current = candidate
            else:
                parts.append(current)
                current = piece
    if current:
        parts.append(current)
    return parts
