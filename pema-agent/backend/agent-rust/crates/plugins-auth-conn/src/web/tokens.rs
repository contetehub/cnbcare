//! Login tokens: JWT signed with HS256 using the `web` plugin's sealed signing key,
//! naming the account (`sub`) and its `token_version` (`ver`) so password changes
//! immediately invalidate all older logins.

use chrono::{DateTime, Duration, Utc};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};

pub const ISSUER: &str = "contete-agent";
pub const ALGORITHM: Algorithm = Algorithm::HS256;

#[derive(Debug, Serialize, Deserialize)]
struct Claims {
    sub: String,
    ver: i64,
    iss: String,
    iat: i64,
    exp: i64,
}

/// Issues a signed HS256 JWT and returns `(token, expires_at)`.
pub fn issue(
    key: &str,
    email: &str,
    version: i64,
    now: DateTime<Utc>,
    lifetime: Duration,
) -> anyhow::Result<(String, DateTime<Utc>)> {
    let expires = now + lifetime;
    let claims = Claims {
        sub: email.to_string(),
        ver: version,
        iss: ISSUER.to_string(),
        iat: now.timestamp(),
        exp: expires.timestamp(),
    };
    let token = jsonwebtoken::encode(
        &Header::new(ALGORITHM),
        &claims,
        &EncodingKey::from_secret(key.as_bytes()),
    )?;
    Ok((token, expires))
}

/// Decodes and validates a JWT, returning `(email, token_version)` if valid and unexpired.
pub fn read(key: &str, token: &str) -> Option<(String, i64)> {
    let mut validation = Validation::new(ALGORITHM);
    validation.set_issuer(&[ISSUER]);
    validation.set_required_spec_claims(&["sub", "exp", "iat"]);
    validation.validate_exp = true;
    validation.validate_aud = false;
    validation.leeway = 0;

    let data = jsonwebtoken::decode::<Claims>(
        token,
        &DecodingKey::from_secret(key.as_bytes()),
        &validation,
    )
    .ok()?;
    Some((data.claims.sub, data.claims.ver))
}
