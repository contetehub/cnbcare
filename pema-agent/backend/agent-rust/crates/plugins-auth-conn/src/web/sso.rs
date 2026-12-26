//! Ed25519 (`EdDSA`) JWKS SSO token verifier for tokens minted by Pema CRM.
//!
//! Configured via optional keys under `[plugins.web]`:
//! - `sso_issuer`
//! - `sso_audience`
//! - `sso_jwks_url` (valid `http://` or `https://` URL)

use std::collections::HashMap;
use std::time::{Duration, Instant};

use agent_proto::Principal;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use serde_json::{Map, Value};
use tokio::sync::{Mutex, RwLock};
use tracing::{debug, warn};

const KEY_SSO_ISSUER: &str = "sso_issuer";
const KEY_SSO_AUDIENCE: &str = "sso_audience";
const KEY_SSO_JWKS_URL: &str = "sso_jwks_url";

const JWKS_FETCH_TIMEOUT: Duration = Duration::from_secs(5);
const JWKS_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const JWKS_REFETCH_COOLDOWN: Duration = Duration::from_secs(10);
const JWT_EXP_LEEWAY_SECS: u64 = 30;

#[derive(Default)]
struct JwksCache {
    keys: HashMap<String, DecodingKey>,
    fetched_at: Option<Instant>,
    last_attempt_at: Option<Instant>,
}

#[derive(Debug, Deserialize)]
struct JwksDocument {
    #[serde(default)]
    keys: Vec<JwkEntry>,
}

#[derive(Debug, Deserialize)]
struct JwkEntry {
    #[serde(default)]
    kty: String,
    #[serde(default)]
    crv: String,
    #[serde(default)]
    x: String,
    #[serde(default)]
    kid: String,
    #[serde(rename = "use", default)]
    key_use: Option<String>,
    #[serde(default)]
    alg: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UnverifiedIssuer {
    #[serde(default)]
    iss: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SsoClaims {
    sub: String,
    #[serde(default)]
    scope: Option<String>,
    iat: i64,
    #[allow(dead_code)]
    exp: i64,
}

fn read_non_empty(config: &Map<String, Value>, key: &str) -> Option<String> {
    config
        .get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn peek_unverified_issuer(token: &str) -> Option<String> {
    let mut parts = token.split('.');
    let _header_b64 = parts.next()?;
    let payload_b64 = parts.next()?;
    let sig_b64 = parts.next()?;
    if parts.next().is_some() || payload_b64.is_empty() || sig_b64.is_empty() {
        return None;
    }
    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64.trim_end_matches('='))
        .ok()?;
    let unverified: UnverifiedIssuer = serde_json::from_slice(&payload_bytes).ok()?;
    unverified.iss
}

fn map_scopes(raw_scope: Option<&str>) -> Vec<String> {
    let mut has_admin = false;
    let mut has_chat = false;
    if let Some(raw) = raw_scope {
        for part in raw.split_whitespace() {
            match part {
                "admin" => has_admin = true,
                "chat" => has_chat = true,
                _ => {}
            }
        }
    }
    if has_admin {
        vec!["admin".to_string(), "chat".to_string()]
    } else if has_chat {
        vec!["chat".to_string()]
    } else {
        Vec::new()
    }
}

/// Verifies Ed25519 (`EdDSA`) SSO JWTs against a remote JWKS endpoint with
/// in-memory caching and unknown-`kid` refetch cooldown.
pub struct SsoVerifier {
    issuer: String,
    audience: String,
    jwks_url: String,
    client: reqwest::Client,
    cache: RwLock<JwksCache>,
    refresh_lock: Mutex<()>,
}

impl SsoVerifier {
    /// Builds an `SsoVerifier` from `[plugins.web]` config.
    ///
    /// Returns `None` unless `sso_issuer`, `sso_audience`, and `sso_jwks_url` are all
    /// non-empty and `sso_jwks_url` is a valid `http://` or `https://` URL.
    pub fn from_config(config: &Map<String, Value>) -> Option<Self> {
        let issuer = read_non_empty(config, KEY_SSO_ISSUER)?;
        let audience = read_non_empty(config, KEY_SSO_AUDIENCE)?;
        let jwks_url = read_non_empty(config, KEY_SSO_JWKS_URL)?;

        let parsed = match reqwest::Url::parse(&jwks_url) {
            Ok(url) => url,
            Err(err) => {
                warn!(error = %err, jwks_url = %jwks_url, "invalid web.sso_jwks_url; SSO disabled");
                return None;
            }
        };
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            warn!(
                jwks_url = %jwks_url,
                "web.sso_jwks_url must be a valid http:// or https:// URL; SSO disabled"
            );
            return None;
        }

        let client = match reqwest::Client::builder()
            .no_proxy()
            .timeout(JWKS_FETCH_TIMEOUT)
            .build()
        {
            Ok(client) => client,
            Err(err) => {
                warn!(error = %err, "failed to build HTTP client for SSO JWKS; SSO disabled");
                return None;
            }
        };

        Some(Self {
            issuer,
            audience,
            jwks_url,
            client,
            cache: RwLock::new(JwksCache::default()),
            refresh_lock: Mutex::new(()),
        })
    }

    /// Validates an EdDSA SSO Bearer JWT and returns its `Principal` (`sso:{sub}`).
    pub async fn verify(&self, token: &str) -> Option<Principal> {
        let header = jsonwebtoken::decode_header(token).ok()?;
        if header.alg != Algorithm::EdDSA {
            return None;
        }
        let kid = header
            .kid
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;

        // Check unverified `iss` before touching the JWKS cache or network.
        if peek_unverified_issuer(token).as_deref() != Some(self.issuer.as_str()) {
            return None;
        }

        let decoding_key = self.resolve_key(kid).await?;

        let mut validation = Validation::new(Algorithm::EdDSA);
        validation.set_issuer(&[self.issuer.as_str()]);
        validation.set_audience(&[self.audience.as_str()]);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        validation.validate_exp = true;
        validation.validate_aud = true;
        validation.leeway = JWT_EXP_LEEWAY_SECS;

        let data = match jsonwebtoken::decode::<SsoClaims>(token, &decoding_key, &validation) {
            Ok(data) => data,
            Err(err) => {
                debug!(error = %err, "SSO JWT verification failed");
                return None;
            }
        };

        let sub = data.claims.sub.trim();
        if sub.is_empty() || data.claims.iat <= 0 {
            return None;
        }

        let scopes = map_scopes(data.claims.scope.as_deref());
        Some(Principal {
            subject: format!("sso:{sub}"),
            scopes,
        })
    }

    async fn resolve_key(&self, kid: &str) -> Option<DecodingKey> {
        let now = Instant::now();
        {
            let cache = self.cache.read().await;
            let fresh = cache
                .fetched_at
                .map(|ts| now.saturating_duration_since(ts) < JWKS_CACHE_TTL)
                .unwrap_or(false);
            if fresh {
                if let Some(key) = cache.keys.get(kid) {
                    return Some(key.clone());
                }
                if cache
                    .last_attempt_at
                    .map(|ts| now.saturating_duration_since(ts) < JWKS_REFETCH_COOLDOWN)
                    .unwrap_or(false)
                {
                    return None;
                }
            } else if cache
                .last_attempt_at
                .map(|ts| now.saturating_duration_since(ts) < JWKS_REFETCH_COOLDOWN)
                .unwrap_or(false)
            {
                return None;
            }
        }

        let _refresh_guard = self.refresh_lock.lock().await;
        let now = Instant::now();
        {
            let cache = self.cache.read().await;
            let fresh = cache
                .fetched_at
                .map(|ts| now.saturating_duration_since(ts) < JWKS_CACHE_TTL)
                .unwrap_or(false);
            if fresh {
                if let Some(key) = cache.keys.get(kid) {
                    return Some(key.clone());
                }
                if cache
                    .last_attempt_at
                    .map(|ts| now.saturating_duration_since(ts) < JWKS_REFETCH_COOLDOWN)
                    .unwrap_or(false)
                {
                    return None;
                }
            } else if cache
                .last_attempt_at
                .map(|ts| now.saturating_duration_since(ts) < JWKS_REFETCH_COOLDOWN)
                .unwrap_or(false)
            {
                return None;
            }
        }

        match self.fetch_jwks().await {
            Ok(new_keys) => {
                let finished_at = Instant::now();
                let found = new_keys.get(kid).cloned();
                let mut cache = self.cache.write().await;
                cache.keys = new_keys;
                cache.fetched_at = Some(finished_at);
                cache.last_attempt_at = Some(finished_at);
                found
            }
            Err(err) => {
                warn!(error = %err, jwks_url = %self.jwks_url, "failed to fetch SSO JWKS");
                let mut cache = self.cache.write().await;
                cache.last_attempt_at = Some(Instant::now());
                None
            }
        }
    }

    async fn fetch_jwks(&self) -> Result<HashMap<String, DecodingKey>, String> {
        let resp = self
            .client
            .get(&self.jwks_url)
            .send()
            .await
            .map_err(|err| format!("request failed: {err}"))?;
        if !resp.status().is_success() {
            return Err(format!("unexpected HTTP status {}", resp.status()));
        }
        let doc: JwksDocument = resp
            .json()
            .await
            .map_err(|err| format!("invalid JWKS JSON: {err}"))?;

        let mut keys = HashMap::new();
        for jwk in doc.keys {
            if jwk.kty != "OKP" || jwk.crv != "Ed25519" {
                continue;
            }
            if let Some(key_use) = jwk.key_use.as_deref() {
                if !key_use.is_empty() && key_use != "sig" {
                    continue;
                }
            }
            if let Some(alg) = jwk.alg.as_deref() {
                if !alg.is_empty() && alg != "EdDSA" {
                    continue;
                }
            }
            let kid = jwk.kid.trim();
            let x = jwk.x.trim();
            if kid.is_empty() || x.is_empty() {
                continue;
            }
            match DecodingKey::from_ed_components(x) {
                Ok(decoding_key) => {
                    keys.insert(kid.to_string(), decoding_key);
                }
                Err(err) => {
                    warn!(error = %err, kid = %kid, "skipping invalid Ed25519 JWK entry");
                }
            }
        }
        Ok(keys)
    }
}
