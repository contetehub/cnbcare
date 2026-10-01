"""Small Vietnamese text helpers shared by privacy, rag and the triage rules."""

from __future__ import annotations

import re
import unicodedata

_WORD = re.compile(r"[a-z0-9]+")


def nfc(text: str) -> str:
    return unicodedata.normalize("NFC", text)


def fold(text: str) -> str:
    """Lowercase, strip Vietnamese diacritics (``đ`` becomes ``d``).

    The result has exactly one character per character of ``nfc(text)``, so a span found in the
    folded text maps 1:1 onto the NFC text. This is what lets every detector work on unaccented
    ASCII patterns and still cope with messages typed with or without diacritics.
    """
    out: list[str] = []
    for ch in unicodedata.normalize("NFC", text):
        if ch in "đĐ":
            out.append("d")
            continue
        base = "".join(c for c in unicodedata.normalize("NFD", ch) if not unicodedata.combining(c))
        out.append(base.lower()[:1] if base else " ")
    return "".join(out)


def words(text: str) -> list[str]:
    """Folded word tokens (letters and digits)."""
    return _WORD.findall(fold(text))
