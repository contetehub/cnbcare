//! Shared primitives: ISO 8601 +07:00 datetimes, JSON objects, pagination, and health response.
//!
//! Mirror of `pema_contracts.common`.

use chrono::{DateTime, FixedOffset, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};

/// Offset in seconds for Vietnam time (+07:00, ICT; Vietnam has no DST).
pub const VN_OFFSET_SECONDS: i32 = 7 * 3600;

/// Fixed +07:00 offset used for every timestamp on the wire.
pub const VN_TZ: FixedOffset = match FixedOffset::east_opt(VN_OFFSET_SECONDS) {
    Some(tz) => tz,
    None => panic!("+07:00 is a valid FixedOffset"),
};

/// IANA timezone matching `PEMA_BOT_TIMEZONE` default (`Asia/Ho_Chi_Minh`).
pub const VN_CHRONO_TZ: chrono_tz::Tz = chrono_tz::Asia::Ho_Chi_Minh;

/// Aware datetime normalized to +07:00 and serialized as ISO 8601 with explicit `+07:00` offset.
pub type VnDatetime = DateTime<FixedOffset>;

/// A JSON object (`dict[str, Any]`); used for opaque payloads (audit details, rule conditions).
pub type JsonObject = serde_json::Map<String, serde_json::Value>;

/// Current time as an aware datetime at `+07:00`.
pub fn now_vn() -> VnDatetime {
    Utc::now().with_timezone(&VN_TZ)
}

/// Current calendar date in Vietnam time (`+07:00`).
pub fn today_vn() -> NaiveDate {
    now_vn().date_naive()
}

/// Convert any aware datetime to `+07:00`.
pub fn to_vn<Tz: TimeZone>(value: DateTime<Tz>) -> VnDatetime {
    value.with_timezone(&VN_TZ)
}

/// Parse an RFC 3339 / ISO 8601 timestamp with explicit UTC offset and normalize to `+07:00`.
/// Naive timestamps (without an explicit offset or `Z`) are rejected.
pub fn parse_vn_datetime(raw: &str) -> Result<VnDatetime, chrono::ParseError> {
    DateTime::parse_from_rfc3339(raw).map(|dt| dt.with_timezone(&VN_TZ))
}

/// Serde adapter for `VnDatetime`: normalizes to `+07:00` on both serialize and deserialize,
/// rejecting naive timestamps.
pub mod vn_datetime {
    use chrono::DateTime;
    use serde::{self, Deserialize, Deserializer, Serializer};

    use super::{VnDatetime, VN_TZ};

    pub fn serialize<S>(value: &VnDatetime, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&value.with_timezone(&VN_TZ).to_rfc3339())
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<VnDatetime, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        DateTime::parse_from_rfc3339(&raw)
            .map(|dt| dt.with_timezone(&VN_TZ))
            .map_err(|_| {
                serde::de::Error::custom(
                    "timestamp must carry an explicit UTC offset (ISO 8601, e.g. +07:00)",
                )
            })
    }
}

/// Serde adapter for `Option<VnDatetime>`.
pub mod opt_vn_datetime {
    use chrono::DateTime;
    use serde::{self, Deserialize, Deserializer, Serializer};

    use super::{VnDatetime, VN_TZ};

    pub fn serialize<S>(value: &Option<VnDatetime>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            Some(dt) => serializer.serialize_some(&dt.with_timezone(&VN_TZ).to_rfc3339()),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<VnDatetime>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = Option::<String>::deserialize(deserializer)?;
        match raw {
            None => Ok(None),
            Some(s) => DateTime::parse_from_rfc3339(&s)
                .map(|dt| Some(dt.with_timezone(&VN_TZ)))
                .map_err(|_| {
                    serde::de::Error::custom(
                        "timestamp must carry an explicit UTC offset (ISO 8601, e.g. +07:00)",
                    )
                }),
        }
    }
}

/// Serde adapter for `Vec<VnDatetime>`.
pub mod vec_vn_datetime {
    use chrono::DateTime;
    use serde::{self, ser::SerializeSeq, Deserialize, Deserializer, Serializer};

    use super::{VnDatetime, VN_TZ};

    pub fn serialize<S>(values: &[VnDatetime], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut seq = serializer.serialize_seq(Some(values.len()))?;
        for dt in values {
            seq.serialize_element(&dt.with_timezone(&VN_TZ).to_rfc3339())?;
        }
        seq.end()
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<VnDatetime>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = Vec::<String>::deserialize(deserializer)?;
        raw.into_iter()
            .map(|s| {
                DateTime::parse_from_rfc3339(&s)
                    .map(|dt| dt.with_timezone(&VN_TZ))
                    .map_err(|_| {
                        serde::de::Error::custom(
                            "timestamp must carry an explicit UTC offset (ISO 8601, e.g. +07:00)",
                        )
                    })
            })
            .collect()
    }
}

/// Serde adapter for PATCH fields where omitted (`None`) differs from explicit `null` (`Some(None)`).
pub mod double_option {
    use serde::{Deserialize, Deserializer};

    pub fn deserialize<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
    where
        T: Deserialize<'de>,
        D: Deserializer<'de>,
    {
        Option::<T>::deserialize(deserializer).map(Some)
    }
}

/// Offset pagination envelope used by every list endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

impl<T> Page<T> {
    pub fn new(items: Vec<T>, total: i64, limit: i64, offset: i64) -> Self {
        Self {
            items,
            total,
            limit,
            offset,
        }
    }
}

fn default_health_status() -> String {
    "ok".to_string()
}

/// Health check response (`GET /health`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    #[serde(default = "default_health_status")]
    pub status: String,
    pub version: String,
}

impl HealthResponse {
    pub fn ok(version: impl Into<String>) -> Self {
        Self {
            status: default_health_status(),
            version: version.into(),
        }
    }
}
