"""PII masking for text that leaves the BE towards the AI worker (``masking_version`` "v1").

Replaces Vietnamese phone numbers, e-mail addresses, national id numbers (CCCD 12 digits, CMND 9
digits) and any extra literal strings the caller knows are identifying (the patient's own name and
phone). The AI worker masks again; this is the first line of defence. Masking is best effort on free
text and never a reason to relax the "no clinic.* access" rule for the AI service.
"""

from __future__ import annotations

import re
from collections.abc import Iterable

MASKING_VERSION = "v1"

_EMAIL = re.compile(r"[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}")
_PHONE = re.compile(r"(?<![\d])(?:\+?84|0)(?:[\s.\-]?\d){8,10}(?![\d])")
_NATIONAL_ID = re.compile(r"(?<![\d])(?:\d{12}|\d{9})(?![\d])")

PLACEHOLDER_PHONE = "[SĐT]"
PLACEHOLDER_EMAIL = "[EMAIL]"
PLACEHOLDER_ID = "[CCCD]"
PLACEHOLDER_NAME = "[TÊN]"


def mask_text(text: str, known_values: Iterable[str] = ()) -> str:
    """Return ``text`` with identifiers replaced by placeholders."""
    masked = text
    for value in sorted({v.strip() for v in known_values if v and len(v.strip()) >= 3}, key=len, reverse=True):
        masked = re.sub(re.escape(value), PLACEHOLDER_NAME, masked, flags=re.IGNORECASE)
    masked = _EMAIL.sub(PLACEHOLDER_EMAIL, masked)
    masked = _PHONE.sub(PLACEHOLDER_PHONE, masked)
    return _NATIONAL_ID.sub(PLACEHOLDER_ID, masked)
