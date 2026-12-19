//! Errors of a model call, classified so the turn loop knows whether retrying can help.

use agent_proto::{ModelError, ModelErrorKind};
use chrono::{DateTime, Utc};
use serde_json::Value;

pub const MAX_RETRY_AFTER_S: f64 = 60.0;
pub const ERROR_MESSAGE_LIMIT: usize = 300;

/// Providers often report an over-long prompt as a generic 400; only the message tells it apart.
pub const CONTEXT_OVERFLOW_MARKERS: &[&str] = &[
    "context length",
    "context_length",
    "context window",
    "maximum context",
    "too many tokens",
    "prompt is too long",
    "reduce the length",
    "exceeds the maximum",
];

pub fn mentions_context_overflow(text: &str) -> bool {
    let lowered = text.to_lowercase();
    CONTEXT_OVERFLOW_MARKERS
        .iter()
        .any(|marker| lowered.contains(marker))
}

/// Parse a `Retry-After` header (seconds or an HTTP date), capped at `MAX_RETRY_AFTER_S`.
pub fn retry_after_seconds(header: Option<&str>) -> Option<f64> {
    let raw = header?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(seconds) = raw.parse::<f64>() {
        if seconds.is_finite() {
            return Some(seconds.clamp(0.0, MAX_RETRY_AFTER_S));
        }
        return None;
    }
    if let Ok(when) = DateTime::parse_from_rfc2822(raw) {
        let delta = when.with_timezone(&Utc) - Utc::now();
        let seconds = (delta.num_milliseconds() as f64) / 1000.0;
        return Some(seconds.clamp(0.0, MAX_RETRY_AFTER_S));
    }
    None
}

pub fn shorten(text: &str) -> String {
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(ERROR_MESSAGE_LIMIT).collect();
    if chars.next().is_some() {
        format!("{prefix}...")
    } else {
        prefix
    }
}

pub(crate) fn extract_provider_error_message(body: &str) -> (Option<String>, String) {
    if let Ok(val) = serde_json::from_str::<Value>(body) {
        if let Some(err_obj) = val.get("error").and_then(Value::as_object) {
            let err_type = err_obj
                .get("type")
                .or_else(|| err_obj.get("code"))
                .and_then(Value::as_str)
                .map(ToString::to_string);
            if let Some(msg) = err_obj.get("message").and_then(Value::as_str) {
                return (err_type, msg.to_string());
            }
        }
        if let Some(msg) = val.get("message").and_then(Value::as_str) {
            return (None, msg.to_string());
        }
    }
    (None, body.trim().to_string())
}

pub fn classify_openai_error(
    status: Option<u16>,
    body_or_message: &str,
    retry_after_header: Option<&str>,
) -> ModelError {
    let (err_type, extracted) = extract_provider_error_message(body_or_message);
    let kind = match status {
        None => ModelErrorKind::Transient,
        Some(401 | 403) => ModelErrorKind::Auth,
        Some(429) => ModelErrorKind::RateLimit,
        Some(code) if code >= 500 => ModelErrorKind::Transient,
        Some(code) if (400..500).contains(&code) && mentions_context_overflow(&extracted) => {
            ModelErrorKind::ContextOverflow
        }
        Some(_) => ModelErrorKind::Unknown,
    };
    let retry_after_s = if kind == ModelErrorKind::RateLimit {
        retry_after_seconds(retry_after_header)
    } else {
        None
    };
    let label = match (status, err_type.as_deref()) {
        (Some(code), Some(t)) => format!("OpenAIError({code} {t})"),
        (Some(code), None) => format!("OpenAIError({code})"),
        (None, Some(t)) => format!("OpenAIConnectionError({t})"),
        (None, None) => "OpenAIConnectionError".to_string(),
    };
    let detail = if extracted.is_empty() {
        label
    } else {
        format!("{label}: {}", shorten(&extracted))
    };
    ModelError::new(kind, detail).with_retry_after(retry_after_s)
}

pub fn classify_openai_reqwest_error(err: &reqwest::Error) -> ModelError {
    let kind = if err.is_timeout() || err.is_connect() || err.is_body() || err.is_request() {
        ModelErrorKind::Transient
    } else {
        ModelErrorKind::Unknown
    };
    ModelError::new(kind, format!("OpenAIRequestError: {}", shorten(&err.to_string())))
}

pub fn classify_anthropic_error(
    status: Option<u16>,
    body_or_message: &str,
    retry_after_header: Option<&str>,
) -> ModelError {
    let (err_type, extracted) = extract_provider_error_message(body_or_message);
    let kind = match status {
        None => match err_type.as_deref() {
            Some("authentication_error" | "permission_error") => ModelErrorKind::Auth,
            Some("rate_limit_error") => ModelErrorKind::RateLimit,
            Some("request_too_large") => ModelErrorKind::ContextOverflow,
            Some("overloaded_error" | "api_error") => ModelErrorKind::Transient,
            Some("invalid_request_error") if mentions_context_overflow(&extracted) => {
                ModelErrorKind::ContextOverflow
            }
            _ => ModelErrorKind::Transient,
        },
        Some(401 | 403) => ModelErrorKind::Auth,
        Some(413) => ModelErrorKind::ContextOverflow,
        Some(429) => ModelErrorKind::RateLimit,
        Some(code) if code >= 500 => ModelErrorKind::Transient,
        Some(code) if (400..500).contains(&code) && mentions_context_overflow(&extracted) => {
            ModelErrorKind::ContextOverflow
        }
        Some(_) => ModelErrorKind::Unknown,
    };
    let retry_after_s = if kind == ModelErrorKind::RateLimit {
        retry_after_seconds(retry_after_header)
    } else {
        None
    };
    let label = match (status, err_type.as_deref()) {
        (Some(code), Some(t)) => format!("AnthropicError({code} {t})"),
        (Some(code), None) => format!("AnthropicError({code})"),
        (None, Some(t)) => format!("AnthropicStreamError({t})"),
        (None, None) => "AnthropicConnectionError".to_string(),
    };
    let detail = if extracted.is_empty() {
        label
    } else {
        format!("{label}: {}", shorten(&extracted))
    };
    ModelError::new(kind, detail).with_retry_after(retry_after_s)
}

pub fn classify_anthropic_reqwest_error(err: &reqwest::Error) -> ModelError {
    let kind = if err.is_timeout() || err.is_connect() || err.is_body() || err.is_request() {
        ModelErrorKind::Transient
    } else {
        ModelErrorKind::Unknown
    };
    ModelError::new(
        kind,
        format!("AnthropicRequestError: {}", shorten(&err.to_string())),
    )
}
