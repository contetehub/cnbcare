"""Runtime settings, read from environment variables (prefix ``PEMA_``) or a local ``.env``.

Nothing here has a real secret as default; secrets are ``None`` until configured. ``.env`` is never
committed (see ``infra/.env.example``).
"""

from __future__ import annotations

from functools import lru_cache

from pydantic import SecretStr
from pydantic_settings import BaseSettings, SettingsConfigDict


class Settings(BaseSettings):
    model_config = SettingsConfigDict(env_prefix="PEMA_", env_file=".env", extra="ignore")

    environment: str = "dev"
    log_level: str = "INFO"

    # Connects as role be_app (RLS applies). Migrations use ``PEMA_MIGRATION_DATABASE_URL``.
    database_url: str = "postgresql+psycopg://be_app@localhost:5432/pema"
    migration_database_url: str = "postgresql+psycopg://postgres@localhost:5432/pema"
    redis_url: str = "redis://localhost:6379/0"

    ai_service_url: str = "http://localhost:8100"
    ai_service_token: SecretStr | None = None
    """Bearer token the BE presents to the AI service (kb proxy)."""
    agent_service_token: SecretStr | None = None
    """Bearer token the AI worker presents to the BE (``/agent/*``)."""

    jwt_secret: SecretStr | None = None
    """HS256 signing key. Required outside ``dev``; in ``dev`` an ephemeral key is generated."""
    session_cookie_name: str = "pema_session"
    session_ttl_minutes: int = 480
    session_max_minutes: int = 10080
    """Absolute lifetime of a login: ``/auth/refresh`` slides the expiry but never past this."""
    cookie_secure: bool | None = None
    """``None`` means a Secure cookie everywhere except ``environment == 'dev'``."""
    login_max_failures: int = 5
    login_lockout_minutes: int = 15

    zalo_personal_enabled: bool = False

    @property
    def cookie_secure_effective(self) -> bool:
        if self.cookie_secure is not None:
            return self.cookie_secure
        return self.environment != "dev"


@lru_cache
def get_settings() -> Settings:
    return Settings()
