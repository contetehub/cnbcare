//! HS256 JWT encoding & decoding for the `pema_session` cookie.
//!
//! Ported from `apps/api/pema/api/dashboard_auth.py` with explicit L2 guard:
//! any token carrying `aud == "pema-agent"` (or agent gateway/events audiences) is strictly rejected.

use chrono::{DateTime, Utc};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::agent_token::{AUDIENCE as AGENT_AUDIENCE, EVENTS_AUDIENCE, GATEWAY_AUDIENCE};
use crate::error::CryptoError;

/// Default session cookie name.
pub const SESSION_COOKIE_NAME: &str = "pema_session";

/// Minimum required length for `PEMA_JWT_SECRET` (fail closed, matches Python `MIN_JWT_SECRET_CHARS = 32`).
pub const MIN_JWT_SECRET_CHARS: usize = 32;

/// Claims carried inside the `pema_session` HS256 JWT.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionJwtClaims {
    pub sub: Uuid,
    pub sid: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iat: Option<i64>,
    pub exp: i64,
}

impl SessionJwtClaims {
    /// Construct session JWT claims from user ID, session ID, issued-at and expiry timestamps.
    pub fn new(
        sub: Uuid,
        sid: Uuid,
        issued_at: DateTime<Utc>,
        expires_at: DateTime<Utc>,
    ) -> Self {
        Self {
            sub,
            sid,
            iat: Some(issued_at.timestamp()),
            exp: expires_at.timestamp(),
        }
    }
}

fn validate_secret(secret: &str) -> Result<(), CryptoError> {
    if secret.len() < MIN_JWT_SECRET_CHARS {
        return Err(CryptoError::InvalidJwtSecret(format!(
            "JWT secret must be at least {MIN_JWT_SECRET_CHARS} characters"
        )));
    }
    Ok(())
}

/// Encode an HS256 session JWT containing `sub`, `sid`, `iat` (if set), and `exp`.
pub fn encode_session_jwt(
    secret: &str,
    claims: &SessionJwtClaims,
) -> Result<String, CryptoError> {
    validate_secret(secret)?;
    let header = Header::new(Algorithm::HS256);
    jsonwebtoken::encode(
        &header,
        claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|err| CryptoError::JwtEncode(err.to_string()))
}

fn has_forbidden_agent_audience(raw_claims: &serde_json::Map<String, Value>) -> Option<&'static str> {
    let aud = raw_claims.get("aud")?;
    let forbidden = [AGENT_AUDIENCE, GATEWAY_AUDIENCE, EVENTS_AUDIENCE];
    match aud {
        Value::String(s) => forbidden.into_iter().find(|&f| s == f),
        Value::Array(items) => {
            for item in items {
                if let Some(s) = item.as_str() {
                    if let Some(&matched) = forbidden.iter().find(|&&f| s == f) {
                        return Some(matched);
                    }
                }
            }
            None
        }
        _ => None,
    }
}

/// Decode and verify an HS256 `pema_session` JWT at time `now`.
///
/// Enforces:
/// - `alg == HS256`
/// - valid HMAC-SHA256 signature using `secret` (>= 32 chars)
/// - L2 guard: rejects any token whose `aud` equals/contains `"pema-agent"` (as well as `"pema-agent-gateway"` / `"pema-agent-events"`)
/// - required `sub` (UUID), `sid` (UUID), and `exp` (`exp > now.timestamp()`, zero leeway)
/// - ignores legacy extra claims such as `cid`
pub fn decode_session_jwt(
    secret: &str,
    token: &str,
    now: DateTime<Utc>,
) -> Result<SessionJwtClaims, CryptoError> {
    validate_secret(secret)?;
    if token.is_empty() {
        return Err(CryptoError::JwtVerify("empty session token".to_string()));
    }

    let header = jsonwebtoken::decode_header(token)
        .map_err(|err| CryptoError::JwtVerify(format!("invalid JWT header: {err}")))?;
    if header.alg != Algorithm::HS256 {
        return Err(CryptoError::JwtVerify(format!(
            "unexpected JWT algorithm {:?}, expected HS256",
            header.alg
        )));
    }

    let mut validation = Validation::new(Algorithm::HS256);
    validation.validate_exp = false;
    validation.validate_aud = false;
    validation.required_spec_claims.clear();

    let decoded = jsonwebtoken::decode::<Value>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &validation,
    )
    .map_err(|err| CryptoError::JwtVerify(err.to_string()))?;

    let obj = decoded
        .claims
        .as_object()
        .ok_or_else(|| CryptoError::JwtVerify("JWT payload must be a JSON object".to_string()))?;

    // L2 invariant: the CRM API never accepts an agent token (`aud == "pema-agent"`) as a session.
    if let Some(bad_aud) = has_forbidden_agent_audience(obj) {
        return Err(CryptoError::ForbiddenAudience(bad_aud.to_string()));
    }

    let exp = obj
        .get("exp")
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f as i64)))
        .ok_or_else(|| CryptoError::JwtVerify("missing or invalid 'exp' claim".to_string()))?;

    if exp <= now.timestamp() {
        return Err(CryptoError::JwtVerify("session token has expired".to_string()));
    }

    let sub_str = obj
        .get("sub")
        .and_then(Value::as_str)
        .ok_or_else(|| CryptoError::JwtVerify("missing 'sub' claim".to_string()))?;
    let sid_str = obj
        .get("sid")
        .and_then(Value::as_str)
        .ok_or_else(|| CryptoError::JwtVerify("missing 'sid' claim".to_string()))?;

    let sub = Uuid::parse_str(sub_str)
        .map_err(|err| CryptoError::JwtVerify(format!("invalid 'sub' UUID: {err}")))?;
    let sid = Uuid::parse_str(sid_str)
        .map_err(|err| CryptoError::JwtVerify(format!("invalid 'sid' UUID: {err}")))?;

    let iat = obj
        .get("iat")
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f as i64)));

    Ok(SessionJwtClaims { sub, sid, iat, exp })
}
