//! Pure domain error vocabulary shared across `crm-domain` modules.
//!
//! Mirrors `pema_contracts.errors.ErrorCode` and `DomainError` for domain-level
//! validation, state transitions, and scheduling conflicts without depending on
//! any other internal crate.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Stable machine-readable error codes emitted by pure domain rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainErrorCode {
    ValidationFailed,
    InvalidState,
    AppointmentConflict,
}

impl DomainErrorCode {
    /// Wire value matching `pema_contracts.errors.ErrorCode`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ValidationFailed => "validation_failed",
            Self::InvalidState => "invalid_state",
            Self::AppointmentConflict => "appointment_conflict",
        }
    }

    /// HTTP status code matching `ERROR_HTTP_STATUS` in `pema_contracts.errors`.
    pub const fn http_status(self) -> u16 {
        match self {
            Self::ValidationFailed => 422,
            Self::InvalidState => 409,
            Self::AppointmentConflict => 409,
        }
    }
}

/// Domain rule failure with Vietnamese UI-safe message (no PII) and optional structured details.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{}: {message}", code.as_str())]
pub struct DomainError {
    pub code: DomainErrorCode,
    pub message: String,
    pub details: Option<Value>,
}

impl DomainError {
    pub fn new(code: DomainErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(
        code: DomainErrorCode,
        message: impl Into<String>,
        details: Value,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            details: Some(details),
        }
    }

    pub fn validation(message: impl Into<String>) -> Self {
        Self::new(DomainErrorCode::ValidationFailed, message)
    }

    pub fn invalid_state(message: impl Into<String>) -> Self {
        Self::new(DomainErrorCode::InvalidState, message)
    }

    pub fn appointment_conflict(message: impl Into<String>, details: Value) -> Self {
        Self::with_details(DomainErrorCode::AppointmentConflict, message, details)
    }

    pub const fn http_status(&self) -> u16 {
        self.code.http_status()
    }
}

pub type DomainResult<T> = Result<T, DomainError>;
