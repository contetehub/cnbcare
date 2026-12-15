//! Time helpers shared by prompt sections and runtime context formatting.

use chrono::{DateTime, Datelike, SecondsFormat, Utc, Weekday};
use chrono_tz::Tz;
use thiserror::Error;

#[derive(Debug, Clone, Error)]
#[error("Unknown time zone: {0}")]
pub struct UnknownTimezoneError(pub String);

pub fn parse_timezone(name: &str) -> Result<Tz, UnknownTimezoneError> {
    name.parse::<Tz>()
        .map_err(|_| UnknownTimezoneError(name.to_string()))
}

/// Fixed English weekday names (never depends on process locale).
pub fn weekday_name(weekday: Weekday) -> &'static str {
    match weekday {
        Weekday::Mon => "Monday",
        Weekday::Tue => "Tuesday",
        Weekday::Wed => "Wednesday",
        Weekday::Thu => "Thursday",
        Weekday::Fri => "Friday",
        Weekday::Sat => "Saturday",
        Weekday::Sun => "Sunday",
    }
}

/// Formats `moment` in `timezone` as e.g. `2026-10-08T14:00:00+07:00 (Thursday, Asia/Ho_Chi_Minh)`.
/// Falls back to UTC if `timezone` is invalid.
pub fn describe_time(moment: DateTime<Utc>, timezone: &str) -> String {
    let (tz, label) = match parse_timezone(timezone) {
        Ok(tz) => (tz, timezone),
        Err(_) => (Tz::UTC, "UTC"),
    };
    let local = moment.with_timezone(&tz);
    let iso = local.to_rfc3339_opts(SecondsFormat::Secs, false);
    format!("{iso} ({}, {label})", weekday_name(local.weekday()))
}
