//! Zalo Official Account (OA) stored credentials and webhook MAC signature verification.

use std::fmt;
use std::hint::black_box;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zalo_domain::OaKeysSet;

/// HTTP header carrying the Zalo OA webhook MAC signature.
pub const OA_SIGNATURE_HEADER: &str = "x-zevent-signature";

/// Expected prefix on `x-zevent-signature` header values (matched case-insensitively).
pub const OA_MAC_PREFIX: &str = "mac=";

/// Stored credentials and cached OAuth token state for a Zalo OA account.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OaStoredCredentials {
    pub app_id: String,
    pub app_secret: String,
    pub oa_secret_key: String,
    pub refresh_token: String,
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default)]
    pub expires_at_unix: Option<i64>,
    #[serde(default)]
    pub configured_at: i64,
}

impl fmt::Debug for OaStoredCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OaStoredCredentials")
            .field("app_id", &self.app_id)
            .field("app_secret", &"[REDACTED]")
            .field("oa_secret_key", &"[REDACTED]")
            .field("refresh_token", &"[REDACTED]")
            .field(
                "access_token",
                &self.access_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("expires_at_unix", &self.expires_at_unix)
            .field("configured_at", &self.configured_at)
            .finish()
    }
}

impl OaStoredCredentials {
    /// Validate and normalize [`OaKeysSet`] into an [`OaStoredCredentials`] record.
    pub fn from_oa_keys(keys: &OaKeysSet, configured_at: i64) -> Result<Self, String> {
        let normalized = keys.normalized()?;
        Ok(Self {
            app_id: normalized.app_id,
            app_secret: normalized.app_secret,
            oa_secret_key: normalized.oa_secret_key,
            refresh_token: normalized.refresh_token,
            access_token: None,
            expires_at_unix: None,
            configured_at,
        })
    }

    /// Deserialize stored credentials from JSON, trim key fields, and validate via [`OaKeysSet::validate`].
    pub fn from_secret_json(raw: &str) -> Result<Self, String> {
        let mut creds: Self = serde_json::from_str(raw)
            .map_err(|err| format!("invalid OA stored credentials JSON: {err}"))?;

        creds.app_id = creds.app_id.trim().to_string();
        creds.app_secret = creds.app_secret.trim().to_string();
        creds.oa_secret_key = creds.oa_secret_key.trim().to_string();
        creds.refresh_token = creds.refresh_token.trim().to_string();
        creds.access_token = creds
            .access_token
            .map(|token| token.trim().to_string())
            .filter(|token| !token.is_empty());

        let keys = OaKeysSet {
            app_id: creds.app_id.clone(),
            app_secret: creds.app_secret.clone(),
            oa_secret_key: creds.oa_secret_key.clone(),
            refresh_token: creds.refresh_token.clone(),
        };
        keys.validate()?;

        Ok(creds)
    }

    /// Compute a stable lowercase SHA-256 hex digest identifying the configured OA keyset.
    ///
    /// Intentionally excludes rotating `access_token` and `refresh_token`.
    pub fn identity_digest(&self) -> String {
        let material = format!(
            "{}:{}:{}:{}",
            self.app_id, self.app_secret, self.oa_secret_key, self.configured_at
        );
        let mut hasher = Sha256::new();
        hasher.update(material.as_bytes());
        hex::encode(hasher.finalize())
    }
}

/// Compute lowercase hex `SHA-256(app_id || raw_body || timestamp || oa_secret_key)`.
pub fn compute_oa_webhook_mac(
    app_id: &str,
    raw_body: &[u8],
    timestamp: &str,
    oa_secret_key: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(app_id.as_bytes());
    hasher.update(raw_body);
    hasher.update(timestamp.as_bytes());
    hasher.update(oa_secret_key.as_bytes());
    hex::encode(hasher.finalize())
}

/// Constant-time verification of a Zalo OA webhook `x-zevent-signature` header.
///
/// Fails closed if any required parameter is empty after trimming, if the `mac=` prefix
/// (case-insensitive) is missing, or if the hex digest does not match.
pub fn verify_oa_webhook_signature(
    app_id: &str,
    oa_secret_key: &str,
    raw_body: &[u8],
    timestamp: &str,
    signature_header: &str,
) -> bool {
    let app_id = app_id.trim();
    let oa_secret_key = oa_secret_key.trim();
    let timestamp = timestamp.trim();
    let header = signature_header.trim();

    if app_id.is_empty()
        || oa_secret_key.is_empty()
        || timestamp.is_empty()
        || header.is_empty()
    {
        return false;
    }

    let prefix_len = OA_MAC_PREFIX.len();
    let Some(prefix_bytes) = header.as_bytes().get(..prefix_len) else {
        return false;
    };
    if !prefix_bytes.eq_ignore_ascii_case(OA_MAC_PREFIX.as_bytes()) {
        return false;
    }

    let provided = header[prefix_len..].trim();
    if provided.is_empty() {
        return false;
    }

    let provided_lower = provided.to_ascii_lowercase();
    let expected = compute_oa_webhook_mac(app_id, raw_body, timestamp, oa_secret_key);
    constant_time_eq(provided_lower.as_bytes(), expected.as_bytes())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    black_box(diff) == 0
}
