"""Pema CSKH agent AI service (schema ai.*). Never imports the BE package ``app``; it reaches the BE
only through the HTTP client in ``ai_worker.tools`` and shares types via ``pema_contracts``.
Owned by package D."""
