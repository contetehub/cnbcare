"""Link a Zalo user id to a patient WITHOUT exposing any personal data before it is verified.

The customer proves who they are in one of two ways:

* by sharing/typing the phone number registered at the clinic (matched on ``phone_hash``), or
* by typing a short code handed out by the reception desk (matched on a code hash).

This module owns only the adapter-side state machine and wording: credential detection, hashing,
attempt counting with lockout, and the replies. The lookup and the link itself are business logic
(B1) reached through ``IdentityLinkPort``. Until the state is ``VERIFIED``:

* replies never contain a name, appointment, record or any other patient data,
* the raw phone/code text is never forwarded to the inbox or the AI (the pipeline consumes it),
* ``IdentityLinkPort.match`` answers only with an opaque ``patient_ref`` or ``None``; the reply to
  the customer is identical for "no such phone" and "wrong code" (no enumeration).
"""

from __future__ import annotations

import hashlib
import hmac
import re
from dataclasses import dataclass, replace
from datetime import datetime, timedelta
from enum import StrEnum
from typing import Protocol

from pydantic import SecretStr

from app.adapters.zalo.common import Clock, now_vn
from pema_contracts.channel import ChannelKind


class CredentialKind(StrEnum):
    PHONE = "phone"
    CODE = "code"


@dataclass(frozen=True, slots=True)
class Credential:
    """A customer-supplied proof, already hashed. The raw value never leaves this module."""

    kind: CredentialKind
    digest: str


_PHONE_TEXT = re.compile(r"^\+?[\d\s.\-()]{9,18}$")
_CODE_TEXT = re.compile(r"^(?:m[aã]\s*[:\-]?\s*)?(\d{6})$", re.IGNORECASE)


def normalize_vn_phone(raw: str) -> str | None:
    """Canonical Vietnamese mobile number ``84XXXXXXXXX`` (11 digits), or ``None`` when not one.

    Accepts ``0901234567``, ``+84 901 234 567``, ``84901234567``, with spaces, dots or dashes.
    """
    digits = re.sub(r"[\s.\-()]", "", raw)
    if digits.startswith("+"):
        digits = digits[1:]
    if not digits.isdigit():
        return None
    if digits.startswith("84") and len(digits) == 11:
        national = digits[2:]
    elif digits.startswith("0") and len(digits) == 10:
        national = digits[1:]
    else:
        return None
    return f"84{national}" if national[0] in "35789" else None


class PhoneHasher:
    """HMAC-SHA256 with a secret pepper, domain separated for phones and codes.

    B1 must hash ``patient.phone`` with exactly ``phone_hash`` (same normalisation, same pepper) when
    it stores ``patient.phone_hash``; otherwise nothing will ever match.
    """

    def __init__(self, pepper: SecretStr) -> None:
        value = pepper.get_secret_value()
        if not value:
            raise ValueError("phone hash pepper must not be empty")
        self._key = value.encode("utf-8")

    def _digest(self, domain: str, value: str) -> str:
        return hmac.new(self._key, f"{domain}:{value}".encode(), hashlib.sha256).hexdigest()

    def phone_hash(self, phone: str) -> str | None:
        normalized = normalize_vn_phone(phone)
        return None if normalized is None else self._digest("phone", normalized)

    def code_hash(self, code: str) -> str:
        return self._digest("code", code.strip())

    def phone_credential(self, phone: str) -> Credential | None:
        digest = self.phone_hash(phone)
        return None if digest is None else Credential(CredentialKind.PHONE, digest)

    def detect_in_text(self, text: str) -> Credential | None:
        """Recognise a message that consists only of a phone number or a reception code."""
        candidate = text.strip()
        if _PHONE_TEXT.match(candidate):
            credential = self.phone_credential(candidate)
            if credential is not None:
                return credential
        code = _CODE_TEXT.match(candidate)
        if code is not None:
            return Credential(CredentialKind.CODE, self.code_hash(code.group(1)))
        return None


class IdentityLinkPort(Protocol):
    """Implemented by the actions/bootstrap side (B1): look the credential up and persist the link."""

    async def match(
        self,
        clinic_slug: str,
        channel: ChannelKind,
        sender_ref: str,
        credential: Credential,
    ) -> str | None:
        """Return the opaque ``patient_ref`` (e.g. ``P025``) and link the identity, else ``None``.

        Must write the audit record itself and consume a one-time code on success.
        """
        ...


class VerificationStatus(StrEnum):
    UNVERIFIED = "unverified"
    VERIFIED = "verified"
    LOCKED = "locked"


@dataclass(frozen=True, slots=True)
class IdentityState:
    status: VerificationStatus = VerificationStatus.UNVERIFIED
    patient_ref: str | None = None
    failed_attempts: int = 0
    locked_until: datetime | None = None
    prompted_at: datetime | None = None


type IdentityKey = tuple[str, str, str]


class IdentityStateStore(Protocol):
    async def get(self, key: IdentityKey) -> IdentityState: ...

    async def put(self, key: IdentityKey, state: IdentityState) -> None: ...


class InMemoryIdentityStore:
    """Per-process state. A durable store is ``channel_identity.patient_id`` (B1)."""

    def __init__(self) -> None:
        self._states: dict[IdentityKey, IdentityState] = {}

    async def get(self, key: IdentityKey) -> IdentityState:
        return self._states.get(key, IdentityState())

    async def put(self, key: IdentityKey, state: IdentityState) -> None:
        self._states[key] = state


PROMPT_TEXT = (
    "Chào bạn, đây là kênh chăm sóc của Phòng khám Pema. Để chúng tôi hỗ trợ đúng hồ sơ của bạn, "
    "vui lòng gửi số điện thoại đã đăng ký tại phòng khám, hoặc nhập mã gồm 6 chữ số do lễ tân cung cấp."
)
VERIFIED_TEXT = "Cảm ơn bạn, Pema đã xác nhận tài khoản Zalo này. Bạn cần hỗ trợ gì ạ?"
FAILED_TEXT = (
    "Pema chưa xác nhận được thông tin này. Bạn vui lòng kiểm tra lại số điện thoại đã đăng ký "
    "hoặc nhờ lễ tân cấp mã mới."
)
LOCKED_TEXT = (
    "Bạn đã nhập sai nhiều lần nên việc xác nhận tạm dừng. Vui lòng liên hệ lễ tân phòng khám để được hỗ trợ."
)
PROMPT_INTERVAL = timedelta(minutes=10)


@dataclass(frozen=True, slots=True)
class VerificationOutcome:
    state: IdentityState
    reply_text: str | None
    consumed: bool
    """True when the message was a credential attempt and must not be forwarded as chat content."""


class VerificationService:
    def __init__(
        self,
        hasher: PhoneHasher,
        link: IdentityLinkPort,
        *,
        store: IdentityStateStore | None = None,
        max_attempts: int = 5,
        lockout: timedelta = timedelta(minutes=30),
        clock: Clock = now_vn,
    ) -> None:
        self._hasher = hasher
        self._link = link
        self._store = store or InMemoryIdentityStore()
        self._max_attempts = max_attempts
        self._lockout = lockout
        self._clock = clock

    @staticmethod
    def key(clinic_slug: str, channel: ChannelKind, sender_ref: str) -> IdentityKey:
        return (clinic_slug, channel.value, sender_ref)

    async def state(self, clinic_slug: str, channel: ChannelKind, sender_ref: str) -> IdentityState:
        key = self.key(clinic_slug, channel, sender_ref)
        state = await self._store.get(key)
        now = self._clock()
        if state.status is VerificationStatus.LOCKED and state.locked_until and now >= state.locked_until:
            state = IdentityState(prompted_at=state.prompted_at)
            await self._store.put(key, state)
        return state

    def credential_from_text(self, text: str | None) -> Credential | None:
        return None if not text else self._hasher.detect_in_text(text)

    def credential_from_shared_phone(self, phone: str) -> Credential | None:
        return self._hasher.phone_credential(phone)

    async def attempt(
        self,
        clinic_slug: str,
        channel: ChannelKind,
        sender_ref: str,
        credential: Credential,
    ) -> VerificationOutcome:
        """Check one credential. Only call this for an unverified identity."""
        key = self.key(clinic_slug, channel, sender_ref)
        state = await self.state(clinic_slug, channel, sender_ref)
        if state.status is VerificationStatus.VERIFIED:
            return VerificationOutcome(state, None, consumed=True)
        if state.status is VerificationStatus.LOCKED:
            return VerificationOutcome(state, LOCKED_TEXT, consumed=True)

        patient_ref = await self._link.match(clinic_slug, channel, sender_ref, credential)
        if patient_ref is not None:
            verified = IdentityState(status=VerificationStatus.VERIFIED, patient_ref=patient_ref)
            await self._store.put(key, verified)
            return VerificationOutcome(verified, VERIFIED_TEXT, consumed=True)

        failures = state.failed_attempts + 1
        if failures >= self._max_attempts:
            locked = replace(
                state,
                status=VerificationStatus.LOCKED,
                failed_attempts=failures,
                locked_until=self._clock() + self._lockout,
            )
            await self._store.put(key, locked)
            return VerificationOutcome(locked, LOCKED_TEXT, consumed=True)
        failed = replace(state, failed_attempts=failures)
        await self._store.put(key, failed)
        return VerificationOutcome(failed, FAILED_TEXT, consumed=True)

    async def prompt_if_due(self, clinic_slug: str, channel: ChannelKind, sender_ref: str) -> str | None:
        """Prompt text for an unverified sender, at most once per ``PROMPT_INTERVAL``."""
        key = self.key(clinic_slug, channel, sender_ref)
        state = await self.state(clinic_slug, channel, sender_ref)
        if state.status is not VerificationStatus.UNVERIFIED:
            return None
        now = self._clock()
        if state.prompted_at is not None and now - state.prompted_at < PROMPT_INTERVAL:
            return None
        await self._store.put(key, replace(state, prompted_at=now))
        return PROMPT_TEXT
