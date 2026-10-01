"""Composition root: the only module allowed to wire api, workers and adapters together."""

from __future__ import annotations

from fastapi import FastAPI

from app.adapters.zalo.wiring import install_zalo_webhooks
from app.api.errors import install_error_handlers
from app.api.router import TAGS_METADATA, build_api_router, build_system_router, unique_operation_id
from app.core.config import get_settings
from app.core.logging import configure_logging
from pema_contracts import __version__

API_TITLE = "Pema CSKH Agent API"
API_DESCRIPTION = (
    "Backend of the Pema Digital Clinic CSKH agent. All timestamps are ISO 8601 with +07:00. "
    "Errors use ErrorResponse with a stable ErrorCode. Mutating endpoints that accept an "
    "Idempotency-Key replay the first result for the same key. Skeleton phase: endpoints return 501."
)


def create_app() -> FastAPI:
    settings = get_settings()
    configure_logging(settings.log_level)
    app = FastAPI(
        title=API_TITLE,
        version=__version__,
        description=API_DESCRIPTION,
        openapi_tags=TAGS_METADATA,
        generate_unique_id_function=unique_operation_id,
        separate_input_output_schemas=False,
    )
    install_error_handlers(app)
    install_zalo_webhooks(app)
    app.include_router(build_system_router())
    app.include_router(build_api_router())
    return app
