"""Password hashing, session JWT and service-token comparison. No secrets are hardcoded here."""

from __future__ import annotations

import hmac
import secrets
from dataclasses import dataclass
from datetime import datetime, timedelta
from uuid import UUID

import jwt
from argon2 import PasswordHasher
from argon2.exceptions import InvalidHashError, VerificationError

from app.core.config import Settings
from app.core.logging import get_logger
from pema_contracts.common import VN_TZ, now_vn
from pema_contracts.errors import DomainError, ErrorCode
from pema_contracts.roles import Role

_log = get_logger(__name__)
_hasher = PasswordHasher()
_ALGORITHM = "HS256"
_ephemeral_secret = secrets.token_urlsafe(48)
# Verified against when the account does not exist, so response time does not reveal it.
_DUMMY_HASH = _hasher.hash(secrets.token_urlsafe(16))


def hash_password(password: str) -> str:
    return _hasher.hash(password)


def verify_password(password: str, password_hash: str | None) -> bool:
    """Constant-effort check. ``None`` (unknown user or no password set) always fails."""
    try:
        matched = _hasher.verify(password_hash or _DUMMY_HASH, password)
    except (VerificationError, InvalidHashError):
        return False
    return matched and password_hash is not None


def password_needs_rehash(password_hash: str) -> bool:
    return _hasher.check_needs_rehash(password_hash)


@dataclass(frozen=True)
class SessionClaims:
    user_id: UUID
    clinic_id: UUID
    role: Role
    auth_time: datetime
    expires_at: datetime


def _secret(settings: Settings) -> str:
    if settings.jwt_secret is not None:
        return settings.jwt_secret.get_secret_value()
    if settings.environment == "dev":
        _log.warning("PEMA_JWT_SECRET is not set; using an ephemeral key (sessions end on restart)")
        return _ephemeral_secret
    raise RuntimeError("PEMA_JWT_SECRET must be set outside the dev environment")


def new_claims(
    settings: Settings,
    user_id: UUID,
    clinic_id: UUID,
    role: Role,
    auth_time: datetime | None = None,
) -> SessionClaims:
    """Claims for a fresh login (``auth_time`` omitted) or a refresh (original ``auth_time``)."""
    now = now_vn()
    started = auth_time or now
    hard_limit = started + timedelta(minutes=settings.session_max_minutes)
    expires = min(now + timedelta(minutes=settings.session_ttl_minutes), hard_limit)
    return SessionClaims(user_id, clinic_id, role, started, expires)


def issue_token(settings: Settings, claims: SessionClaims) -> str:
    payload: dict[str, object] = {
        "sub": str(claims.user_id),
        "cid": str(claims.clinic_id),
        "role": claims.role.value,
        "iat": int(now_vn().timestamp()),
        "auth": int(claims.auth_time.timestamp()),
        "exp": int(claims.expires_at.timestamp()),
        "typ": "staff",
    }
    return jwt.encode(payload, _secret(settings), algorithm=_ALGORITHM)


def decode_token(settings: Settings, token: str) -> SessionClaims:
    try:
        data = jwt.decode(
            token,
            _secret(settings),
            algorithms=[_ALGORITHM],
            options={"require": ["sub", "cid", "role", "exp", "auth", "typ"]},
        )
        if data["typ"] != "staff":
            raise ValueError("wrong token type")
        return SessionClaims(
            user_id=UUID(str(data["sub"])),
            clinic_id=UUID(str(data["cid"])),
            role=Role(str(data["role"])),
            auth_time=datetime.fromtimestamp(int(data["auth"]), tz=VN_TZ),
            expires_at=datetime.fromtimestamp(int(data["exp"]), tz=VN_TZ),
        )
    except (jwt.PyJWTError, ValueError, KeyError) as exc:
        raise DomainError(ErrorCode.UNAUTHENTICATED, "Phiên đăng nhập không hợp lệ hoặc đã hết hạn.") from exc


def service_token_matches(settings: Settings, presented: str | None) -> bool:
    """Constant-time compare with the configured agent token. An unset token matches nobody."""
    if presented is None or settings.agent_service_token is None:
        return False
    expected = settings.agent_service_token.get_secret_value()
    return bool(expected) and hmac.compare_digest(presented.encode(), expected.encode())
