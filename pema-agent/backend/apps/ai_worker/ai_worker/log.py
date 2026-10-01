"""Logging helpers. Rule: log ids, codes, counts and durations, never message text.

``configure_logging`` also installs a safety net: every record passes through the PII masker before
it is formatted, so a stray phone number in an exception message still never reaches a handler.
"""

from __future__ import annotations

import logging

from ai_worker.privacy import contains_pii, mask_text


class PiiScrubFilter(logging.Filter):
    """Mask PII in the final message of a record (and drop the raw args and traceback text)."""

    def filter(self, record: logging.LogRecord) -> bool:
        message = record.getMessage()
        if contains_pii(message):
            record.msg = mask_text(message).text
            record.args = None
        if record.exc_info is not None:
            # Exception text can embed user input: keep the type, mask the rest, drop the traceback.
            exc = record.exc_info[1]
            record.exc_text = mask_text(f"{type(exc).__name__}: {exc}").text if exc is not None else None
            record.exc_info = None
        return True


def get_logger(name: str) -> logging.Logger:
    logger = logging.getLogger(name)
    if not any(isinstance(f, PiiScrubFilter) for f in logger.filters):
        logger.addFilter(PiiScrubFilter())
    return logger


def configure_logging(level: str = "INFO") -> None:
    root = logging.getLogger()
    root.setLevel(level.upper())
    if not root.handlers:
        handler = logging.StreamHandler()
        handler.setFormatter(logging.Formatter("%(asctime)s %(levelname)s %(name)s %(message)s"))
        root.addHandler(handler)
    for handler in root.handlers:
        if not any(isinstance(f, PiiScrubFilter) for f in handler.filters):
            handler.addFilter(PiiScrubFilter())
    logging.getLogger("httpx").setLevel(logging.WARNING)
