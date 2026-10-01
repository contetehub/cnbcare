"""Fixtures of the runtime-settings tests (package D1): a fresh in-memory ``RuntimeSettingsSnapshot`` of one clinic
with an encryption key, the LLM environment cleared, and every cache reset afterwards."""

from __future__ import annotations

from collections.abc import Iterator

import pytest

from pema.config import env as env_module
from pema.config.env_llm import get_llm_env
from pema.config.runtime_settings_store import (
    InMemoryRuntimeSettingsStore,
    RuntimeSettingsSnapshot,
    install_runtime_settings,
    use_settings_clinic,
)
from pema.config.runtime_tuning_settings import reset_tuning_provider
from pema.config.testing_settings import LLM_ENV_NAMES, SettingsEnv
from pema_contracts.testing import FAKE_CLINIC_ID


@pytest.fixture
def settings_env(monkeypatch: pytest.MonkeyPatch) -> Iterator[SettingsEnv]:
    for name in LLM_ENV_NAMES:
        monkeypatch.delenv(name, raising=False)
    monkeypatch.setenv("PEMA_SECRET_ENCRYPTION_KEY", "a" * 64)
    env_module.get_settings.cache_clear()
    get_llm_env.cache_clear()
    store = InMemoryRuntimeSettingsStore()
    snapshot = RuntimeSettingsSnapshot(store)
    install_runtime_settings(snapshot)
    with use_settings_clinic(FAKE_CLINIC_ID):
        yield SettingsEnv(store, snapshot, monkeypatch)
    reset_tuning_provider()
    env_module.get_settings.cache_clear()
    get_llm_env.cache_clear()
