"""Error codes and the error envelope shared by BE, FE and the AI worker's HTTP client."""

from __future__ import annotations

from enum import StrEnum

from pydantic import Field

from pema_contracts.common import ApiModel, JsonObject


class ErrorCode(StrEnum):
    """Stable machine-readable error codes. ``message`` is Vietnamese UI text; ``code`` never changes."""

    UNAUTHENTICATED = "unauthenticated"
    FORBIDDEN = "forbidden"
    NOT_FOUND = "not_found"
    VALIDATION_FAILED = "validation_failed"
    VERSION_CONFLICT = "version_conflict"
    """Optimistic locking: the ``version`` sent is not the stored one."""
    DUPLICATE_REQUEST = "duplicate_request"
    """Same ``Idempotency-Key`` with a different body."""
    INVALID_STATE = "invalid_state"
    """E.g. task already resolved, review item already decided."""
    APPOINTMENT_CONFLICT = "appointment_conflict"
    RATE_LIMITED = "rate_limited"
    NOT_IMPLEMENTED = "not_implemented"
    CONSENT_REQUIRED = "consent_required"
    MARKETING_OPT_OUT = "marketing_opt_out"
    CHANNEL_UNAVAILABLE = "channel_unavailable"
    CHANNEL_KILL_SWITCH_ON = "channel_kill_switch_on"
    CHANNEL_DAILY_CAP_REACHED = "channel_daily_cap_reached"
    CHANNEL_OUTSIDE_SEND_WINDOW = "channel_outside_send_window"
    CHANNEL_RECIPIENT_NOT_REACHABLE = "channel_recipient_not_reachable"
    """E.g. personal Zalo: recipient is not a friend / never messaged the bot."""
    CHANNEL_WEBHOOK_REJECTED = "channel_webhook_rejected"
    REVIEW_REQUIRED = "review_required"
    """Content with medical meaning cannot be sent without a human decision."""
    AI_UNAVAILABLE = "ai_unavailable"
    INTERNAL = "internal"


ERROR_HTTP_STATUS: dict[ErrorCode, int] = {
    ErrorCode.UNAUTHENTICATED: 401,
    ErrorCode.FORBIDDEN: 403,
    ErrorCode.NOT_FOUND: 404,
    ErrorCode.VALIDATION_FAILED: 422,
    ErrorCode.VERSION_CONFLICT: 409,
    ErrorCode.DUPLICATE_REQUEST: 409,
    ErrorCode.INVALID_STATE: 409,
    ErrorCode.APPOINTMENT_CONFLICT: 409,
    ErrorCode.RATE_LIMITED: 429,
    ErrorCode.NOT_IMPLEMENTED: 501,
    ErrorCode.CONSENT_REQUIRED: 422,
    ErrorCode.MARKETING_OPT_OUT: 422,
    ErrorCode.CHANNEL_UNAVAILABLE: 503,
    ErrorCode.CHANNEL_KILL_SWITCH_ON: 409,
    ErrorCode.CHANNEL_DAILY_CAP_REACHED: 429,
    ErrorCode.CHANNEL_OUTSIDE_SEND_WINDOW: 409,
    ErrorCode.CHANNEL_RECIPIENT_NOT_REACHABLE: 422,
    ErrorCode.CHANNEL_WEBHOOK_REJECTED: 401,
    ErrorCode.REVIEW_REQUIRED: 409,
    ErrorCode.AI_UNAVAILABLE: 503,
    ErrorCode.INTERNAL: 500,
}
"""HTTP status each code maps to. The mapping is part of the contract."""


class ErrorBody(ApiModel):
    code: ErrorCode
    message: str = Field(description="Vietnamese text safe to show in the UI. Never contains PII.")
    details: JsonObject | None = None
    request_id: str | None = None


class ErrorResponse(ApiModel):
    """Body of every non-2xx response."""

    error: ErrorBody


class DomainError(Exception):
    """Raised by ``actions/`` and mapped to ``ErrorResponse`` by the API layer.

    Also used by adapters and by the AI worker's BE client so that one vocabulary crosses all
    boundaries. ``message`` must not contain PII or clinical content.
    """

    def __init__(
        self,
        code: ErrorCode,
        message: str,
        *,
        details: JsonObject | None = None,
    ) -> None:
        super().__init__(f"{code.value}: {message}")
        self.code = code
        self.message = message
        self.details = details

    @property
    def http_status(self) -> int:
        return ERROR_HTTP_STATUS[self.code]

    def to_response(self, request_id: str | None = None) -> ErrorResponse:
        return ErrorResponse(
            error=ErrorBody(
                code=self.code,
                message=self.message,
                details=self.details,
                request_id=request_id,
            )
        )
