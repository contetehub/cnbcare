"""Settings of the Zalo Bot API adapter, read from ``PEMA_ZALO_BOT_*`` environment variables.

Token and webhook secret have no default: with either missing the adapter refuses every webhook
(fail closed) and every send. Nothing here is ever logged.
"""

from __future__ import annotations

from pydantic import Field, SecretStr, field_validator
from pydantic_settings import BaseSettings, SettingsConfigDict

from app.adapters.zalo.allowlist import Allowlist


class BotApiConfig(BaseSettings):
    model_config = SettingsConfigDict(env_prefix="PEMA_ZALO_BOT_", env_file=".env", extra="ignore")

    token: SecretStr | None = None
    """Bot token from the Zalo Bot Creator; part of the API URL, treat as a secret."""
    webhook_secret: SecretStr | None = None
    """Value registered with ``setWebhook``; Zalo echoes it in ``X-Bot-Api-Secret-Token``."""
    api_base_url: str = "https://bot-api.zaloplatforms.com"
    request_timeout_seconds: float = Field(default=10.0, gt=0)
    max_retries: int = Field(default=2, ge=0, le=5)

    allowlist: str = ""
    """Comma separated Zalo user ids allowed to chat with the bot. Empty = open (everyone)."""
    inbound_rate_limit_per_minute: int = Field(default=20, ge=1)
    batch_window_seconds: float = Field(default=3.0, ge=0)
    batch_max_wait_seconds: float = Field(default=10.0, ge=0)
    batch_max_items: int = Field(default=20, ge=1)

    proactive_daily_cap: int = Field(default=60, ge=0)
    proactive_window_start: str | None = Field(default="08:00", pattern=r"^\d{2}:\d{2}$")
    proactive_window_end: str | None = Field(default="20:00", pattern=r"^\d{2}:\d{2}$")
    proactive_kill_switch: bool = False

    phone_hash_pepper: SecretStr | None = None
    """Secret salt of ``phone_hash`` (HMAC-SHA256); must equal the pepper used to hash patient phones."""
    verification_max_attempts: int = Field(default=5, ge=1)
    verification_lockout_minutes: int = Field(default=30, ge=1)

    @field_validator("token", "webhook_secret", "phone_hash_pepper", mode="before")
    @classmethod
    def _blank_secret_is_none(cls, value: object) -> object:
        """``KEY=`` copied from .env.example means "not configured", not an empty secret."""
        return None if isinstance(value, str) and not value.strip() else value

    def build_allowlist(self) -> Allowlist:
        return Allowlist.from_csv(self.allowlist)
