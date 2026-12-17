//! Error codes and the error envelope shared across API, actions, live stream and workers.
//!
//! Mirror 1:1 of `pema_contracts.errors`.

use std::fmt;
use std::str::FromStr;

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::common::JsonObject;

/// Stable machine-readable error codes. `message` is Vietnamese UI text; `code` never changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Unauthenticated,
    Forbidden,
    NotFound,
    ValidationFailed,
    /// Optimistic locking: the `version` sent is not the stored one.
    VersionConflict,
    /// Same `Idempotency-Key` with a different body.
    DuplicateRequest,
    /// E.g. task already resolved, review item already decided.
    InvalidState,
    AppointmentConflict,
    RateLimited,
    NotImplemented,
    ConsentRequired,
    MarketingOptOut,
    ChannelUnavailable,
    ChannelKillSwitchOn,
    ChannelDailyCapReached,
    ChannelOutsideSendWindow,
    /// E.g. personal Zalo: recipient is not a friend / never messaged the bot.
    ChannelRecipientNotReachable,
    ChannelWebhookRejected,
    /// Content with medical meaning cannot be sent without a human decision.
    ReviewRequired,
    AiUnavailable,
    /// The active policy profile forbids the operation.
    PolicyDenied,
    /// `patient_channel`: external channel id is not yet linked to a verified patient record.
    IdentityNotVerified,
    /// Tool is disabled by agent, account, channel or policy profile.
    ToolUnavailable,
    /// Schedule rejected by the parser (too dense, past, bad cron).
    InvalidSchedule,
    /// MCP server not bound to the agent (default-deny) or tool fingerprint drifted.
    McpServerUnapproved,
    KbSourceInvalid,
    PayloadTooLarge,
    /// Another operator holds the thread.
    ThreadLocked,
    /// Conversation has no clinic identity to send through.
    NoIdentity,
    Internal,
}

impl ErrorCode {
    /// All error codes defined by the contract.
    pub const ALL: &'static [ErrorCode] = &[
        Self::Unauthenticated,
        Self::Forbidden,
        Self::NotFound,
        Self::ValidationFailed,
        Self::VersionConflict,
        Self::DuplicateRequest,
        Self::InvalidState,
        Self::AppointmentConflict,
        Self::RateLimited,
        Self::NotImplemented,
        Self::ConsentRequired,
        Self::MarketingOptOut,
        Self::ChannelUnavailable,
        Self::ChannelKillSwitchOn,
        Self::ChannelDailyCapReached,
        Self::ChannelOutsideSendWindow,
        Self::ChannelRecipientNotReachable,
        Self::ChannelWebhookRejected,
        Self::ReviewRequired,
        Self::AiUnavailable,
        Self::PolicyDenied,
        Self::IdentityNotVerified,
        Self::ToolUnavailable,
        Self::InvalidSchedule,
        Self::McpServerUnapproved,
        Self::KbSourceInvalid,
        Self::PayloadTooLarge,
        Self::ThreadLocked,
        Self::NoIdentity,
        Self::Internal,
    ];

    /// Stable snake_case wire string of this code.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unauthenticated => "unauthenticated",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::ValidationFailed => "validation_failed",
            Self::VersionConflict => "version_conflict",
            Self::DuplicateRequest => "duplicate_request",
            Self::InvalidState => "invalid_state",
            Self::AppointmentConflict => "appointment_conflict",
            Self::RateLimited => "rate_limited",
            Self::NotImplemented => "not_implemented",
            Self::ConsentRequired => "consent_required",
            Self::MarketingOptOut => "marketing_opt_out",
            Self::ChannelUnavailable => "channel_unavailable",
            Self::ChannelKillSwitchOn => "channel_kill_switch_on",
            Self::ChannelDailyCapReached => "channel_daily_cap_reached",
            Self::ChannelOutsideSendWindow => "channel_outside_send_window",
            Self::ChannelRecipientNotReachable => "channel_recipient_not_reachable",
            Self::ChannelWebhookRejected => "channel_webhook_rejected",
            Self::ReviewRequired => "review_required",
            Self::AiUnavailable => "ai_unavailable",
            Self::PolicyDenied => "policy_denied",
            Self::IdentityNotVerified => "identity_not_verified",
            Self::ToolUnavailable => "tool_unavailable",
            Self::InvalidSchedule => "invalid_schedule",
            Self::McpServerUnapproved => "mcp_server_unapproved",
            Self::KbSourceInvalid => "kb_source_invalid",
            Self::PayloadTooLarge => "payload_too_large",
            Self::ThreadLocked => "thread_locked",
            Self::NoIdentity => "no_identity",
            Self::Internal => "internal",
        }
    }

    /// HTTP status code mapped to this error code (part of the API contract).
    pub const fn http_status(self) -> StatusCode {
        match self {
            Self::Unauthenticated => StatusCode::UNAUTHORIZED,
            Self::Forbidden => StatusCode::FORBIDDEN,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::ValidationFailed => StatusCode::UNPROCESSABLE_ENTITY,
            Self::VersionConflict => StatusCode::CONFLICT,
            Self::DuplicateRequest => StatusCode::CONFLICT,
            Self::InvalidState => StatusCode::CONFLICT,
            Self::AppointmentConflict => StatusCode::CONFLICT,
            Self::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            Self::NotImplemented => StatusCode::NOT_IMPLEMENTED,
            Self::ConsentRequired => StatusCode::UNPROCESSABLE_ENTITY,
            Self::MarketingOptOut => StatusCode::UNPROCESSABLE_ENTITY,
            Self::ChannelUnavailable => StatusCode::SERVICE_UNAVAILABLE,
            Self::ChannelKillSwitchOn => StatusCode::CONFLICT,
            Self::ChannelDailyCapReached => StatusCode::TOO_MANY_REQUESTS,
            Self::ChannelOutsideSendWindow => StatusCode::CONFLICT,
            Self::ChannelRecipientNotReachable => StatusCode::UNPROCESSABLE_ENTITY,
            Self::ChannelWebhookRejected => StatusCode::UNAUTHORIZED,
            Self::ReviewRequired => StatusCode::CONFLICT,
            Self::AiUnavailable => StatusCode::SERVICE_UNAVAILABLE,
            Self::PolicyDenied => StatusCode::FORBIDDEN,
            Self::IdentityNotVerified => StatusCode::CONFLICT,
            Self::ToolUnavailable => StatusCode::UNPROCESSABLE_ENTITY,
            Self::InvalidSchedule => StatusCode::UNPROCESSABLE_ENTITY,
            Self::McpServerUnapproved => StatusCode::CONFLICT,
            Self::KbSourceInvalid => StatusCode::UNPROCESSABLE_ENTITY,
            Self::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::ThreadLocked => StatusCode::CONFLICT,
            Self::NoIdentity => StatusCode::CONFLICT,
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// Numeric HTTP status code.
    pub const fn status_u16(self) -> u16 {
        self.http_status().as_u16()
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ErrorCode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "unauthenticated" => Ok(Self::Unauthenticated),
            "forbidden" => Ok(Self::Forbidden),
            "not_found" => Ok(Self::NotFound),
            "validation_failed" => Ok(Self::ValidationFailed),
            "version_conflict" => Ok(Self::VersionConflict),
            "duplicate_request" => Ok(Self::DuplicateRequest),
            "invalid_state" => Ok(Self::InvalidState),
            "appointment_conflict" => Ok(Self::AppointmentConflict),
            "rate_limited" => Ok(Self::RateLimited),
            "not_implemented" => Ok(Self::NotImplemented),
            "consent_required" => Ok(Self::ConsentRequired),
            "marketing_opt_out" => Ok(Self::MarketingOptOut),
            "channel_unavailable" => Ok(Self::ChannelUnavailable),
            "channel_kill_switch_on" => Ok(Self::ChannelKillSwitchOn),
            "channel_daily_cap_reached" => Ok(Self::ChannelDailyCapReached),
            "channel_outside_send_window" => Ok(Self::ChannelOutsideSendWindow),
            "channel_recipient_not_reachable" => Ok(Self::ChannelRecipientNotReachable),
            "channel_webhook_rejected" => Ok(Self::ChannelWebhookRejected),
            "review_required" => Ok(Self::ReviewRequired),
            "ai_unavailable" => Ok(Self::AiUnavailable),
            "policy_denied" => Ok(Self::PolicyDenied),
            "identity_not_verified" => Ok(Self::IdentityNotVerified),
            "tool_unavailable" => Ok(Self::ToolUnavailable),
            "invalid_schedule" => Ok(Self::InvalidSchedule),
            "mcp_server_unapproved" => Ok(Self::McpServerUnapproved),
            "kb_source_invalid" => Ok(Self::KbSourceInvalid),
            "payload_too_large" => Ok(Self::PayloadTooLarge),
            "thread_locked" => Ok(Self::ThreadLocked),
            "no_identity" => Ok(Self::NoIdentity),
            "internal" => Ok(Self::Internal),
            other => Err(format!("unknown error code: {other}")),
        }
    }
}

/// Inner body of [`ErrorResponse`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    /// Vietnamese text safe to show in the UI. Never contains PII.
    pub message: String,
    #[serde(default)]
    pub details: Option<JsonObject>,
    #[serde(default)]
    pub request_id: Option<String>,
}

/// Body of every non-2xx API response: `{"error": {...}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorResponse {
    pub error: ErrorBody,
}

/// Domain error returned by actions/services and converted to an HTTP [`ErrorResponse`].
///
/// `message` must never contain PII or clinical content.
#[derive(Debug, Clone, PartialEq, Error)]
#[error("{code}: {message}")]
pub struct DomainError {
    pub code: ErrorCode,
    pub message: String,
    pub details: Option<JsonObject>,
    pub request_id: Option<String>,
}

impl DomainError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
            request_id: None,
        }
    }

    pub fn with_details(
        code: ErrorCode,
        message: impl Into<String>,
        details: JsonObject,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            details: Some(details),
            request_id: None,
        }
    }

    pub fn with_detail(mut self, key: impl Into<String>, value: serde_json::Value) -> Self {
        self.details
            .get_or_insert_with(JsonObject::new)
            .insert(key.into(), value);
        self
    }

    pub fn with_request_id(mut self, request_id: Option<String>) -> Self {
        self.request_id = request_id;
        self
    }

    pub const fn http_status(&self) -> StatusCode {
        self.code.http_status()
    }

    pub fn to_response(&self, request_id: Option<String>) -> ErrorResponse {
        ErrorResponse {
            error: ErrorBody {
                code: self.code,
                message: self.message.clone(),
                details: self.details.clone(),
                request_id: request_id.or_else(|| self.request_id.clone()),
            },
        }
    }

    pub fn unauthenticated(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Unauthenticated, message)
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Forbidden, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, message)
    }

    pub fn validation_failed(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::ValidationFailed, message)
    }

    pub fn version_conflict(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::VersionConflict, message)
    }

    pub fn invalid_state(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidState, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }
}

impl IntoResponse for DomainError {
    fn into_response(self) -> Response {
        let status = self.http_status();
        let body = self.to_response(None);
        (
            status,
            [(
                header::CACHE_CONTROL,
                HeaderValue::from_static("no-store"),
            )],
            Json(body),
        )
            .into_response()
    }
}

/// Standard result alias using [`DomainError`].
pub type DomainResult<T> = Result<T, DomainError>;
