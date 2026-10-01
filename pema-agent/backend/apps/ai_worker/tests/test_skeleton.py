"""Smoke test: the package skeleton imports. Package D adds the real suites."""

from __future__ import annotations

import importlib

import pytest

MODULES = [
    "ai_worker",
    "ai_worker.tools",
    "ai_worker.llm",
    "ai_worker.privacy",
    "ai_worker.rag",
    "ai_worker.graphs",
    "ai_worker.eval",
]


@pytest.mark.parametrize("name", MODULES)
def test_module_imports(name: str) -> None:
    assert importlib.import_module(name) is not None
