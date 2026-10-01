"""Runtime settings of the AI worker, read from ``PEMA_AI_*`` environment variables.

Secrets (service token, database password) only come from the environment; nothing here has a real
default for them.
"""

from __future__ import annotations

from pydantic import Field, SecretStr
from pydantic_settings import BaseSettings, SettingsConfigDict


class Settings(BaseSettings):
    model_config = SettingsConfigDict(env_prefix="PEMA_AI_", env_file=None, extra="ignore")

    # LLM gateway (OpenAI-compatible server on the same host: Ollama or llama-server).
    llm_base_url: str = "http://127.0.0.1:11434/v1"
    llm_api_key: SecretStr = SecretStr("ollama")
    llm_model: str = "qwen3:8b"
    embed_model: str = "bge-m3"
    llm_timeout_s: float = Field(default=90.0, gt=0)
    llm_max_retries: int = Field(default=2, ge=0, le=5)

    # Postgres, role ai_service (schema ai.* only).
    database_url: SecretStr | None = None

    # Redis queue shared with the BE.
    redis_url: str = "redis://127.0.0.1:6379/0"
    queue_key: str = "pema:ai:jobs"
    queue_processing_key: str = "pema:ai:jobs:processing"
    queue_dead_key: str = "pema:ai:jobs:dead"

    # BE HTTP client (service token with permission agent.submit).
    be_base_url: str = "http://127.0.0.1:8000"
    be_service_token: SecretStr | None = None
    be_timeout_s: float = Field(default=15.0, gt=0)

    # Worker behaviour.
    job_timeout_s: float = Field(default=120.0, gt=0, description="Hard cap per job; then CSKH fallback.")
    max_attempts: int = Field(default=3, ge=1, le=10)
    concurrency: int = Field(default=1, ge=1, le=8)
    kb_min_score: float = Field(default=0.0, ge=0.0, description="RRF score floor for a KB hit to count.")
    log_level: str = "INFO"
