"""Local archive for media received on personal Zalo accounts (realtime and catchup).

Zalo CDN URLs expire after a short window. Every media attachment heard in a kept chat is downloaded once
from Zalo's whitelisted HTTPS hosts, deduplicated on disk under ``<media_dir>/<sha256[:2]>/<sha256><ext>``,
and indexed in ``Store`` under ``media:<item_id>``. A ``mediaseen:<account_id>:<message_id>`` marker keeps
catchup replays from downloading the same message twice.
"""

from __future__ import annotations

import asyncio
import hashlib
import logging
import mimetypes
import os
import re
import tempfile
import time
from collections.abc import Mapping
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path
from typing import Any, Final
from urllib.parse import unquote, urljoin, urlparse

import httpx
from pydantic import BaseModel

from .inbound import ZaloInbound
from .models import MediaItemOut
from .store import MAX_KEY_CHARS, Store

MEDIA: Final = "media:"
MEDIA_SEEN: Final = "mediaseen:"
ALLOWED_HOST_SUFFIXES: Final = (".zdn.vn", ".zadn.vn", ".zalo.me", ".zaloapp.com")
MAX_REDIRECTS: Final = 3
MAX_MEDIA_BYTES: Final = 25 * 1024 * 1024
TIMEOUT_S: Final = 20.0
MEDIA_ID_RE: Final = re.compile(r"^[0-9]{13}-[0-9a-f]{12}$")
_SAFE_EXT_RE: Final = re.compile(r"^\.[a-z0-9]{1,10}$")
_UNSAFE_NAME_RE: Final = re.compile(r'[<>:"/\\|?*\x00-\x1f]+')
_REDIRECT_STATUSES: Final = frozenset({301, 302, 303, 307, 308})
_CONTENT_URL_FIELDS: Final = ("href", "hd", "normal", "fileUrl")
_MAX_FILENAME_CHARS: Final = 120

_MIME_TO_EXT: Final[dict[str, str]] = {
    "image/jpeg": ".jpg",
    "image/jpg": ".jpg",
    "image/png": ".png",
    "image/gif": ".gif",
    "image/webp": ".webp",
    "image/bmp": ".bmp",
    "image/heic": ".heic",
    "video/mp4": ".mp4",
    "video/quicktime": ".mov",
    "video/webm": ".webm",
    "audio/mpeg": ".mp3",
    "audio/mp4": ".m4a",
    "audio/aac": ".aac",
    "audio/ogg": ".ogg",
    "audio/wav": ".wav",
    "application/pdf": ".pdf",
    "application/zip": ".zip",
    "application/msword": ".doc",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document": ".docx",
    "application/vnd.ms-excel": ".xls",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet": ".xlsx",
    "application/vnd.ms-powerpoint": ".ppt",
    "application/vnd.openxmlformats-officedocument.presentationml.presentation": ".pptx",
    "text/plain": ".txt",
    "text/csv": ".csv",
}

_KIND_DEFAULT_EXT: Final[dict[str, str]] = {
    "image": ".jpg",
    "video": ".mp4",
    "audio": ".m4a",
    "file": ".bin",
}

logger = logging.getLogger(__name__)


@dataclass(frozen=True, slots=True)
class _Candidate:
    url: str
    kind: str
    filename_hint: str


@dataclass(frozen=True, slots=True)
class _Downloaded:
    data: bytes
    sha256: str
    mime_type: str


class _MediaRecord(BaseModel):
    id: str
    account_id: str
    thread_id: str
    is_group: bool = False
    sender_id: str = ""
    sender_name: str = ""
    message_id: str = ""
    filename: str
    mime_type: str = "application/octet-stream"
    size_bytes: int = 0
    sha256: str
    kind: str = "file"
    created_at: datetime
    rel_path: str = ""


def _to_out(record: _MediaRecord) -> MediaItemOut:
    return MediaItemOut(
        id=record.id,
        account_id=record.account_id,
        thread_id=record.thread_id,
        is_group=record.is_group,
        sender_id=record.sender_id,
        sender_name=record.sender_name,
        message_id=record.message_id,
        filename=record.filename,
        mime_type=record.mime_type,
        size_bytes=record.size_bytes,
        sha256=record.sha256,
        kind=record.kind,
        created_at=record.created_at,
    )


def _is_allowed_url(url: str) -> bool:
    """Allow only HTTPS URLs hosted on Zalo's own CDN/media domains (SSRF guard)."""
    try:
        parsed = urlparse(url)
    except ValueError:
        return False
    if parsed.scheme.lower() != "https":
        return False
    if parsed.username is not None or parsed.password is not None:
        return False
    host = (parsed.hostname or "").rstrip(".").lower()
    if not host:
        return False
    return any(host.endswith(suffix) and len(host) > len(suffix) for suffix in ALLOWED_HOST_SUFFIXES)


def _infer_kind(msg_type: str) -> str:
    lowered = msg_type.lower()
    if "photo" in lowered:
        return "image"
    if "video" in lowered:
        return "video"
    if "voice" in lowered or "sound" in lowered:
        return "audio"
    return "file"


def _safe_filename(raw: str) -> str:
    if not raw:
        return ""
    # Strip both POSIX and Windows directory separators before sanitizing.
    leaf = raw.replace("\\", "/").rsplit("/", 1)[-1]
    cleaned = _UNSAFE_NAME_RE.sub("_", leaf)
    cleaned = " ".join(cleaned.split()).strip(" .")
    if not cleaned or cleaned in (".", ".."):
        return ""
    if len(cleaned) > _MAX_FILENAME_CHARS:
        ext = _safe_ext(cleaned)
        stem = cleaned[: _MAX_FILENAME_CHARS - len(ext)].rstrip(" .")
        cleaned = f"{stem}{ext}" if stem else cleaned[:_MAX_FILENAME_CHARS]
    return cleaned


def _safe_ext(name: str) -> str:
    ext = Path(name).suffix.lower()
    return ext if _SAFE_EXT_RE.fullmatch(ext) else ""


def _guess_ext(mime_type: str) -> str:
    if not mime_type:
        return ""
    known = _MIME_TO_EXT.get(mime_type.lower())
    if known:
        return known
    guessed = mimetypes.guess_extension(mime_type.lower()) or ""
    return guessed.lower() if _SAFE_EXT_RE.fullmatch(guessed.lower()) else ""


def _extract_filename_hint(content: Mapping[str, Any]) -> str:
    for key in ("fileName", "title"):
        value = content.get(key)
        if isinstance(value, str) and value.strip():
            safe = _safe_filename(value)
            if safe:
                return safe
    return ""


def _extract_candidates(msg: ZaloInbound) -> list[_Candidate]:
    seen_urls: set[str] = set()
    candidates: list[_Candidate] = []
    content = msg.raw.get("content")
    content_map: Mapping[str, Any] | None = content if isinstance(content, Mapping) else None
    filename_hint = _extract_filename_hint(content_map) if content_map is not None else ""

    for raw_url in msg.image_urls:
        url = raw_url.strip()
        if url and url not in seen_urls:
            seen_urls.add(url)
            candidates.append(_Candidate(url=url, kind="image", filename_hint=filename_hint))

    if content_map is not None:
        kind = _infer_kind(str(msg.raw.get("msgType") or ""))
        for field in _CONTENT_URL_FIELDS:
            raw_val = content_map.get(field)
            if not isinstance(raw_val, str):
                continue
            url = raw_val.strip()
            if not url.startswith(("https://", "http://")):
                continue
            if url not in seen_urls:
                seen_urls.add(url)
                candidates.append(_Candidate(url=url, kind=kind, filename_hint=filename_hint))
            break

    return candidates


def _resolve_name_and_ext(
    candidate: _Candidate, sha256: str, raw_mime: str
) -> tuple[str, str, str]:
    url_leaf = _safe_filename(unquote(urlparse(candidate.url).path))
    safe_name = _safe_filename(candidate.filename_hint) or url_leaf
    ext = _safe_ext(safe_name) or _safe_ext(url_leaf) or _guess_ext(raw_mime)
    if not ext:
        ext = _KIND_DEFAULT_EXT.get(candidate.kind, ".bin")
    if not safe_name:
        safe_name = f"{candidate.kind}-{sha256[:12]}{ext}"
    elif not _safe_ext(safe_name):
        safe_name = f"{safe_name}{ext}"
    mime_type = raw_mime or (mimetypes.guess_type(safe_name)[0] or "application/octet-stream")
    return safe_name, ext, mime_type


def _seen_key(account_id: str, message_id: str) -> str:
    key = f"{MEDIA_SEEN}{account_id}:{message_id}"
    if len(key) <= MAX_KEY_CHARS:
        return key
    digest = hashlib.sha1(f"{account_id}:{message_id}".encode()).hexdigest()
    return f"{MEDIA_SEEN}{account_id}:{digest}"


def _write_deduped_file(media_dir: Path, sha256: str, ext: str, data: bytes) -> str:
    root = media_dir.resolve()
    shard_dir = root / sha256[:2]
    shard_dir.mkdir(parents=True, exist_ok=True)
    for existing in shard_dir.glob(f"{sha256}.*"):
        if existing.is_file() and existing.resolve().is_relative_to(root):
            return f"{sha256[:2]}/{existing.name}"
    target = shard_dir / f"{sha256}{ext}"
    if not target.exists():
        fd, tmp_name = tempfile.mkstemp(prefix=".tmp-", dir=shard_dir)
        tmp_path = Path(tmp_name)
        try:
            with os.fdopen(fd, "wb") as handle:
                handle.write(data)
            os.replace(tmp_path, target)
        except BaseException:
            tmp_path.unlink(missing_ok=True)
            raise
    return f"{sha256[:2]}/{target.name}"


class MediaArchive:
    def __init__(
        self,
        store: Store,
        media_dir: Path,
        *,
        transport: httpx.AsyncBaseTransport | None = None,
    ) -> None:
        self._store = store
        self._media_dir = media_dir
        self._media_dir.mkdir(parents=True, exist_ok=True)
        self._transport = transport
        self._in_flight: set[str] = set()

    async def ingest_from_message(self, msg: ZaloInbound) -> int:
        """Download and archive every allowed media URL on ``msg``; returns how many items were saved."""
        candidates = _extract_candidates(msg)
        if not candidates:
            return 0
        seen = _seen_key(msg.account_id, msg.message_id)
        if seen in self._in_flight:
            return 0
        self._in_flight.add(seen)
        try:
            if await self._store.get(seen) is not None:
                return 0
            saved = 0
            for candidate in candidates:
                downloaded = await self._download(candidate.url)
                if downloaded is None:
                    continue
                filename, ext, mime_type = _resolve_name_and_ext(
                    candidate, downloaded.sha256, downloaded.mime_type
                )
                rel_path = await asyncio.to_thread(
                    _write_deduped_file, self._media_dir, downloaded.sha256, ext, downloaded.data
                )
                now_ts = time.time()
                url_hash = hashlib.sha1(
                    f"{msg.account_id}:{msg.message_id}:{candidate.url}".encode()
                ).hexdigest()[:12]
                item_id = f"{int(now_ts * 1000):013d}-{url_hash}"
                record = _MediaRecord(
                    id=item_id,
                    account_id=msg.account_id,
                    thread_id=msg.thread_id,
                    is_group=msg.is_group,
                    sender_id=msg.sender_id,
                    sender_name=msg.sender_name,
                    message_id=msg.message_id,
                    filename=filename,
                    mime_type=mime_type,
                    size_bytes=len(downloaded.data),
                    sha256=downloaded.sha256,
                    kind=candidate.kind,
                    created_at=datetime.fromtimestamp(now_ts, tz=UTC),
                    rel_path=rel_path,
                )
                await self._store.put(f"{MEDIA}{item_id}", record.model_dump(mode="json"))
                saved += 1
            if saved > 0:
                await self._store.put(seen, {"at": time.time(), "count": saved})
            return saved
        finally:
            self._in_flight.discard(seen)

    async def list(
        self,
        *,
        account_id: str | None = None,
        thread_id: str | None = None,
        query: str = "",
        limit: int = 50,
        offset: int = 0,
    ) -> list[MediaItemOut]:
        """Newest first; ``query`` matches filename, sender_name, thread_id or kind (case-insensitive)."""
        needle = query.strip().casefold()
        found: list[MediaItemOut] = []
        for _, raw in await self._store.list(MEDIA):
            if not isinstance(raw, Mapping):
                continue
            try:
                record = _MediaRecord.model_validate(raw)
            except Exception:
                continue
            if account_id and record.account_id != account_id:
                continue
            if thread_id and record.thread_id != thread_id:
                continue
            if needle and not (
                needle in record.filename.casefold()
                or needle in record.sender_name.casefold()
                or needle in record.thread_id.casefold()
                or needle in record.kind.casefold()
            ):
                continue
            found.append(_to_out(record))
        found.sort(key=lambda item: (item.created_at, item.id), reverse=True)
        start = max(0, offset)
        end = start + max(0, limit)
        return found[start:end]

    async def get_file(self, media_id: str) -> tuple[MediaItemOut, Path] | None:
        if not MEDIA_ID_RE.fullmatch(media_id):
            return None
        raw = await self._store.get(f"{MEDIA}{media_id}")
        if not isinstance(raw, Mapping):
            return None
        record = _MediaRecord.model_validate(raw)
        path = self._resolve_record_path(record)
        if path is None or not path.is_file():
            return None
        return _to_out(record), path

    async def delete(self, media_id: str) -> bool:
        if not MEDIA_ID_RE.fullmatch(media_id):
            return False
        key = f"{MEDIA}{media_id}"
        raw = await self._store.get(key)
        if not isinstance(raw, Mapping):
            return False
        record = _MediaRecord.model_validate(raw)
        deleted = await self._store.delete(key)
        if not deleted:
            return False
        still_used = False
        for _, other_raw in await self._store.list(MEDIA):
            if isinstance(other_raw, Mapping) and other_raw.get("sha256") == record.sha256:
                still_used = True
                break
        if not still_used:
            path = self._resolve_record_path(record)
            if path is not None:
                await asyncio.to_thread(path.unlink, missing_ok=True)
        return True

    async def stats(self) -> dict[str, int]:
        total_items = 0
        by_sha: dict[str, int] = {}
        for _, raw in await self._store.list(MEDIA):
            if not isinstance(raw, Mapping):
                continue
            try:
                record = _MediaRecord.model_validate(raw)
            except Exception:
                continue
            total_items += 1
            by_sha.setdefault(record.sha256, max(0, record.size_bytes))
        return {
            "total_items": total_items,
            "unique_files": len(by_sha),
            "total_bytes": sum(by_sha.values()),
        }

    def _resolve_record_path(self, record: _MediaRecord) -> Path | None:
        root = self._media_dir.resolve()
        rel = record.rel_path or f"{record.sha256[:2]}/{record.sha256}{_safe_ext(record.filename)}"
        candidate = (root / rel).resolve()
        if candidate == root or not candidate.is_relative_to(root):
            return None
        return candidate

    async def _download(self, url: str) -> _Downloaded | None:
        current_url = url
        async with httpx.AsyncClient(
            follow_redirects=False, timeout=TIMEOUT_S, transport=self._transport
        ) as client:
            for step in range(MAX_REDIRECTS + 1):
                if not _is_allowed_url(current_url):
                    logger.debug("media url refused by SSRF whitelist")
                    return None
                try:
                    async with client.stream("GET", current_url) as response:
                        if response.status_code in _REDIRECT_STATUSES:
                            if step >= MAX_REDIRECTS:
                                return None
                            location = response.headers.get("location")
                            if not location:
                                return None
                            current_url = urljoin(current_url, location.strip())
                            continue
                        if response.status_code != 200:
                            return None
                        raw_len = response.headers.get("content-length")
                        if raw_len is not None:
                            try:
                                if int(raw_len) > MAX_MEDIA_BYTES:
                                    return None
                            except ValueError:
                                pass
                        buf = bytearray()
                        hasher = hashlib.sha256()
                        async for chunk in response.aiter_bytes():
                            if len(buf) + len(chunk) > MAX_MEDIA_BYTES:
                                return None
                            buf.extend(chunk)
                            hasher.update(chunk)
                        if not buf:
                            return None
                        raw_mime = (
                            response.headers.get("content-type", "").split(";", 1)[0].strip().lower()
                        )
                        return _Downloaded(data=bytes(buf), sha256=hasher.hexdigest(), mime_type=raw_mime)
                except httpx.HTTPError as err:
                    logger.debug("media download failed (%s)", type(err).__name__)
                    return None
        return None
