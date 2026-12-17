//! Helpers shared by every action module: clock, optimistic locking, LIKE escaping, and safe DB
//! error mapping.
//!
//! 1:1 Rust port of `pema/clinic/actions/_common.py`.

use chrono::{DateTime, NaiveDate, Utc};
use crm_contracts::common::{today_vn as contracts_today_vn, JsonObject};
use crm_contracts::errors::{DomainError, DomainResult, ErrorCode};
use crm_domain::error::DomainErrorCode as PureDomainErrorCode;

pub const VERSION_CONFLICT_MESSAGE: &str =
    "Bản ghi đã được người khác thay đổi. Hãy tải lại rồi thử lại.";
pub const NOT_FOUND_MESSAGE: &str = "Không tìm thấy dữ liệu trong phòng khám này.";

/// Current UTC timestamp.
pub fn now_utc() -> DateTime<Utc> {
    Utc::now()
}

/// Current calendar date in Vietnam time (`+07:00`).
pub fn today_vn() -> NaiveDate {
    contracts_today_vn()
}

/// Build a 404 `DomainError` with optional Vietnamese subject suffix.
pub fn not_found(what: &str) -> DomainError {
    let message = if what.is_empty() {
        NOT_FOUND_MESSAGE.to_string()
    } else {
        format!("{NOT_FOUND_MESSAGE} ({what})")
    };
    DomainError::new(ErrorCode::NotFound, message)
}

/// Optimistic lock check: the client edited `expected`; the stored row is at `actual`.
pub fn check_version(actual: i32, expected: i32) -> DomainResult<()> {
    if actual != expected {
        let mut details = JsonObject::new();
        details.insert("current_version".to_string(), serde_json::json!(actual));
        return Err(DomainError::with_details(
            ErrorCode::VersionConflict,
            VERSION_CONFLICT_MESSAGE,
            details,
        ));
    }
    Ok(())
}

/// Return a 409 `VersionConflict` error (for concurrent update races).
pub fn version_conflict() -> DomainError {
    DomainError::new(ErrorCode::VersionConflict, VERSION_CONFLICT_MESSAGE)
}

/// Escape `\`, `%`, and `_` for a `LIKE ... ESCAPE '\'` pattern.
pub fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Returns `true` when `err` is a PostgreSQL `unique_violation` (SQLSTATE `23505`).
pub fn is_unique_violation(err: &sqlx::Error) -> bool {
    matches!(
        err,
        sqlx::Error::Database(db_err) if db_err.code().as_deref() == Some("23505")
    )
}

/// Returns `true` when `err` is a PostgreSQL `foreign_key_violation` (SQLSTATE `23503`).
pub fn is_foreign_key_violation(err: &sqlx::Error) -> bool {
    matches!(
        err,
        sqlx::Error::Database(db_err) if db_err.code().as_deref() == Some("23503")
    )
}

/// Returns `true` when `err` is a PostgreSQL `check_violation` (SQLSTATE `23514`).
pub fn is_check_violation(err: &sqlx::Error) -> bool {
    matches!(
        err,
        sqlx::Error::Database(db_err) if db_err.code().as_deref() == Some("23514")
    )
}

/// Returns `true` when Postgres's `clinic.finance_closed_period_guard` trigger rejected the write.
pub fn is_closed_period_error(err: &sqlx::Error) -> bool {
    matches!(
        err,
        sqlx::Error::Database(db_err) if db_err.message().contains("finance period is closed")
    )
}

/// Map a `sqlx::Error` to a safe Vietnamese [`DomainError`] without leaking SQL, DSN, or PII.
pub fn map_db_err(err: sqlx::Error) -> DomainError {
    match err {
        sqlx::Error::RowNotFound => not_found(""),
        sqlx::Error::Database(db_err) => {
            let code = db_err.code().map(std::borrow::Cow::into_owned);
            let constraint = db_err.constraint().map(str::to_owned);
            let msg = db_err.message();

            if msg.contains("finance period is closed") {
                return DomainError::invalid_state(crm_domain::finance::PERIOD_CLOSED_MESSAGE);
            }
            if matches!(code.as_deref(), Some("40001") | Some("40P01")) {
                tracing::warn!(
                    sqlstate = code.as_deref().unwrap_or("unknown"),
                    "database serialization/deadlock conflict"
                );
                return version_conflict();
            }

            tracing::error!(
                sqlstate = code.as_deref().unwrap_or("unknown"),
                constraint = constraint.as_deref().unwrap_or(""),
                "database query failed"
            );
            DomainError::internal("Lỗi cơ sở dữ liệu.")
        }
        sqlx::Error::PoolTimedOut | sqlx::Error::PoolClosed => {
            tracing::error!("database connection pool unavailable");
            DomainError::internal("Cơ sở dữ liệu tạm thời không phản hồi.")
        }
        sqlx::Error::Io(_) | sqlx::Error::Tls(_) => {
            tracing::error!("database transport/IO error");
            DomainError::internal("Không thể kết nối tới cơ sở dữ liệu.")
        }
        _ => {
            tracing::error!("unexpected database driver error");
            DomainError::internal("Lỗi hệ thống cơ sở dữ liệu.")
        }
    }
}

/// Convert a pure [`crm_domain::DomainError`] into a wire [`crm_contracts::DomainError`].
pub fn map_pure_domain_err(err: crm_domain::DomainError) -> DomainError {
    let code = match err.code {
        PureDomainErrorCode::ValidationFailed => ErrorCode::ValidationFailed,
        PureDomainErrorCode::InvalidState => ErrorCode::InvalidState,
        PureDomainErrorCode::AppointmentConflict => ErrorCode::AppointmentConflict,
    };
    let details = err.details.and_then(|val| val.as_object().cloned());
    match details {
        Some(obj) => DomainError::with_details(code, err.message, obj),
        None => DomainError::new(code, err.message),
    }
}
