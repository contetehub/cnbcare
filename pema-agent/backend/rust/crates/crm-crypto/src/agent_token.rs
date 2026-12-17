//! Ed25519 signing keys, JWKS thumbprint, EdDSA JWT minting (staff agent-token & outbound
//! agent-events), and Ed25519 JWT verification for `/api/v1/agent-gateway`.
//!
//! Ported from:
//! - `apps/api/pema/api/agent_token.py`
//! - `apps/api/pema/composition/agent_events_worker.py`
//! - `apps/api/pema/api/agent_gateway_auth.py` (signature & claims verification)

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{DateTime, Duration, Utc};
use ed25519_dalek::pkcs8::spki::der::pem::LineEnding;
use ed25519_dalek::pkcs8::{DecodePrivateKey, DecodePublicKey, EncodePrivateKey};
use ed25519_dalek::{Signature, Signer, SigningKey as DalekSigningKey, VerifyingKey};
use rand::rngs::OsRng;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::CryptoError;

/// Issuer for tokens signed by the CRM backend (`agent-token` and `agent-events`).
pub const ISSUER: &str = "pema-clinic";

/// Audience for staff agent-token (`POST /auth/agent-token`).
pub const AUDIENCE: &str = "pema-agent";

/// Audience for outbound event worker (`PEMA_AGENT_EVENTS_URL`, L3).
pub const EVENTS_AUDIENCE: &str = "pema-agent-events";

/// Expected issuer for inbound `/api/v1/agent-gateway` tokens signed by `crm-signer` (L2).
pub const GATEWAY_ISSUER: &str = "pema-crm-signer";

/// Expected audience for inbound `/api/v1/agent-gateway` tokens (L2).
pub const GATEWAY_AUDIENCE: &str = "pema-agent-gateway";

/// JWS algorithm identifier for Ed25519.
pub const ALGORITHM: &str = "EdDSA";

/// Default TTL in seconds for staff agent tokens and outbound event tokens (2 minutes).
pub const TOKEN_TTL_SECONDS: i64 = 120;

/// Maximum accepted lifetime (`exp - iat`) in seconds for agent-gateway JWTs.
pub const GATEWAY_MAX_LIFETIME_SECS: i64 = 120;

/// Clock skew leeway in seconds for agent-gateway JWT verification.
pub const GATEWAY_LEEWAY_SECS: i64 = 10;

/// Filename of the PKCS#8 Ed25519 private key inside `PEMA_DATA_DIR`.
pub const KEY_FILE: &str = "agent-token-ed25519.pem";

/// Scope embedded in staff agent tokens.
pub const ADMIN_SCOPE: &str = "admin";

/// Public JWK representation served by `GET /.well-known/jwks.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicJwk {
    pub kty: String,
    pub crv: String,
    pub x: String,
    pub kid: String,
    #[serde(rename = "use")]
    pub key_use: String,
    pub alg: String,
}

/// Ed25519 signing key with precomputed RFC 7638 JWK thumbprint (`kid`) and base64url public key (`x`).
#[derive(Clone)]
pub struct SigningKey {
    private: DalekSigningKey,
    kid: String,
    x: String,
}

impl std::fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SigningKey")
            .field("kid", &self.kid)
            .field("x", &self.x)
            .finish_non_exhaustive()
    }
}

impl SigningKey {
    /// Construct from an `ed25519_dalek::SigningKey`, computing `x` and RFC 7638 `kid`.
    pub fn from_dalek(private: DalekSigningKey) -> Self {
        let raw_pub = private.verifying_key().to_bytes();
        let x = URL_SAFE_NO_PAD.encode(raw_pub);
        let kid = compute_jwk_thumbprint(&x);
        Self { private, kid, x }
    }

    /// Generate a fresh in-memory Ed25519 signing key.
    pub fn generate() -> Self {
        let private = DalekSigningKey::generate(&mut OsRng);
        Self::from_dalek(private)
    }

    /// Parse from a PKCS#8 PEM string.
    pub fn from_pkcs8_pem(pem: &str) -> Result<Self, CryptoError> {
        let private = DalekSigningKey::from_pkcs8_pem(pem)
            .map_err(|err| CryptoError::InvalidSigningKey(err.to_string()))?;
        Ok(Self::from_dalek(private))
    }

    /// Export as PKCS#8 PEM string.
    pub fn to_pkcs8_pem(&self) -> Result<String, CryptoError> {
        self.private
            .to_pkcs8_pem(LineEnding::LF)
            .map(|z| z.to_string())
            .map_err(|err| CryptoError::InvalidSigningKey(err.to_string()))
    }

    /// RFC 7638 JWK SHA-256 thumbprint (base64url, unpadded).
    pub fn kid(&self) -> &str {
        &self.kid
    }

    /// Raw 32-byte public key encoded as unpadded base64url.
    pub fn x(&self) -> &str {
        &self.x
    }

    /// Underlying Ed25519 verifying (public) key.
    pub fn verifying_key(&self) -> VerifyingKey {
        self.private.verifying_key()
    }

    /// Public JWK entry (`kty: "OKP"`, `crv: "Ed25519"`, `use: "sig"`, `alg: "EdDSA"`).
    pub fn public_jwk(&self) -> PublicJwk {
        PublicJwk {
            kty: "OKP".to_string(),
            crv: "Ed25519".to_string(),
            x: self.x.clone(),
            kid: self.kid.clone(),
            key_use: "sig".to_string(),
            alg: ALGORITHM.to_string(),
        }
    }

    /// Convenience JWKS document `{"keys": [self.public_jwk()]}`.
    pub fn jwks_json(&self) -> Value {
        serde_json::json!({ "keys": [self.public_jwk()] })
    }

    /// Sign arbitrary JWT claims JSON with EdDSA and header `{"alg":"EdDSA","typ":"JWT","kid":...}`.
    pub fn sign_jwt<T: Serialize>(&self, claims: &T) -> Result<String, CryptoError> {
        let header = serde_json::json!({
            "alg": ALGORITHM,
            "typ": "JWT",
            "kid": self.kid,
        });
        let header_json = serde_json::to_vec(&header)?;
        let claims_json = serde_json::to_vec(claims)?;

        let header_b64 = URL_SAFE_NO_PAD.encode(&header_json);
        let claims_b64 = URL_SAFE_NO_PAD.encode(&claims_json);
        let signing_input = format!("{header_b64}.{claims_b64}");

        let signature: Signature = self.private.sign(signing_input.as_bytes());
        let sig_b64 = URL_SAFE_NO_PAD.encode(signature.to_bytes());
        Ok(format!("{signing_input}.{sig_b64}"))
    }
}

/// Compute RFC 7638 JWK SHA-256 thumbprint for an Ed25519 public key `x` (base64url).
///
/// Members are serialized in strict lexical order (`crv`, `kty`, `x`) with no whitespace.
pub fn compute_jwk_thumbprint(x_b64url: &str) -> String {
    let canonical = format!(r#"{{"crv":"Ed25519","kty":"OKP","x":"{x_b64url}"}}"#);
    URL_SAFE_NO_PAD.encode(Sha256::digest(canonical.as_bytes()))
}

/// Atomically load or create `<data_dir>/agent-token-ed25519.pem` (PKCS#8 PEM).
///
/// Mirrors Python `load_or_create_key`: writes a temporary sibling file with `create_new(true)`
/// (mode `0600` on Unix) and hard-links it into place so concurrent processes never observe a
/// half-written file and never overwrite an already-published key.
pub fn load_or_create_key(data_dir: &Path) -> Result<SigningKey, CryptoError> {
    let path = data_dir.join(KEY_FILE);
    if !path.exists() {
        fs::create_dir_all(data_dir)?;
        let fresh = SigningKey::generate();
        let pem = fresh.to_pkcs8_pem()?;

        let draft = data_dir.join(format!(".{KEY_FILE}.{}", Uuid::new_v4().simple()));
        let write_result = (|| -> std::io::Result<()> {
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = opts.open(&draft)?;
            file.write_all(pem.as_bytes())?;
            file.sync_all()?;
            drop(file);

            match fs::hard_link(&draft, &path) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
                Err(err) => Err(err),
            }
        })();

        let _ = fs::remove_file(&draft);
        write_result?;
    }

    let pem_text = fs::read_to_string(&path)?;
    SigningKey::from_pkcs8_pem(&pem_text)
}

/// Input identity for minting a staff agent-token (`aud = "pema-agent"`).
#[derive(Debug, Clone)]
pub struct AgentTokenSubject {
    pub user_id: Uuid,
    pub display_name: String,
    pub role: String,
    pub session_expires_at: DateTime<Utc>,
}

/// Claims encoded in a staff agent-token (`aud = "pema-agent"`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaffAgentTokenClaims {
    pub iss: String,
    pub aud: String,
    pub sub: String,
    pub name: String,
    pub role: String,
    pub scope: String,
    pub iat: i64,
    pub exp: i64,
    pub jti: String,
}

/// Mint an EdDSA JWT for a signed-in staff member (`iss = "pema-clinic"`, `aud = "pema-agent"`).
///
/// Expiry is capped to `min(at + 2 min, subject.session_expires_at)`.
pub fn mint_agent_token(
    key: &SigningKey,
    subject: &AgentTokenSubject,
    at: DateTime<Utc>,
) -> Result<(String, DateTime<Utc>), CryptoError> {
    let ttl_exp = at + Duration::seconds(TOKEN_TTL_SECONDS);
    let expires_at = if ttl_exp < subject.session_expires_at {
        ttl_exp
    } else {
        subject.session_expires_at
    };

    let claims = StaffAgentTokenClaims {
        iss: ISSUER.to_string(),
        aud: AUDIENCE.to_string(),
        sub: subject.user_id.to_string(),
        name: subject.display_name.clone(),
        role: subject.role.clone(),
        scope: ADMIN_SCOPE.to_string(),
        iat: at.timestamp(),
        exp: expires_at.timestamp(),
        jti: Uuid::new_v4().simple().to_string(),
    };

    let token = key.sign_jwt(&claims)?;
    Ok((token, expires_at))
}

/// Claims encoded in an outbound event worker JWT (`aud = "pema-agent-events"`, L3).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentEventTokenClaims {
    pub iss: String,
    pub aud: String,
    pub iat: i64,
    pub exp: i64,
    pub jti: String,
    pub event: Value,
}

/// Mint an EdDSA JWT for an outbound CRM event (`iss = "pema-clinic"`, `aud = "pema-agent-events"`).
///
/// Matches `agent_events_worker.py`: `event` claim is `{"kind": kind, **payload}` and `jti` is `event_id`.
pub fn mint_agent_event_token(
    key: &SigningKey,
    event_id: Uuid,
    kind: &str,
    payload: &Value,
    at: DateTime<Utc>,
) -> Result<String, CryptoError> {
    let mut event_obj = Map::new();
    event_obj.insert("kind".to_string(), Value::String(kind.to_string()));
    if let Some(map) = payload.as_object() {
        for (k, v) in map {
            event_obj.insert(k.clone(), v.clone());
        }
    }

    let issued = at.timestamp();
    let claims = AgentEventTokenClaims {
        iss: ISSUER.to_string(),
        aud: EVENTS_AUDIENCE.to_string(),
        iat: issued,
        exp: issued + TOKEN_TTL_SECONDS,
        jti: event_id.to_string(),
        event: Value::Object(event_obj),
    };

    key.sign_jwt(&claims)
}

/// Verified claims of an inbound `/api/v1/agent-gateway` EdDSA JWT (L2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentGatewayClaims {
    pub iss: String,
    pub aud: AudienceClaim,
    pub iat: i64,
    pub exp: i64,
    pub jti: String,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub sub: Option<String>,
}

impl AgentGatewayClaims {
    /// Returns `true` if `permission` is present in the whitespace-separated `scope` claim.
    pub fn has_scope(&self, permission: &str) -> bool {
        self.scope
            .as_deref()
            .unwrap_or("")
            .split_whitespace()
            .any(|s| s == permission)
    }
}

/// JWT `aud` claim (RFC 7519 allows either a single string or an array of strings).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AudienceClaim {
    One(String),
    Many(Vec<String>),
}

impl AudienceClaim {
    pub fn contains(&self, expected: &str) -> bool {
        match self {
            AudienceClaim::One(s) => s == expected,
            AudienceClaim::Many(list) => list.iter().any(|s| s == expected),
        }
    }
}

/// Decode a base64url string (padded or unpadded) into bytes.
fn decode_b64url_flexible(input: &str) -> Result<Vec<u8>, CryptoError> {
    let stripped = input.trim().trim_end_matches('=');
    URL_SAFE_NO_PAD
        .decode(stripped)
        .map_err(|err| CryptoError::InvalidPublicKey(format!("invalid base64url: {err}")))
}

/// Split comma-separated key entries without splitting commas inside JSON objects/arrays or strings.
fn split_key_entries(raw: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;

    for (idx, ch) in raw.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' | '[' => depth += 1,
            '}' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&raw[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start <= raw.len() {
        parts.push(&raw[start..]);
    }
    parts
}

fn parse_jwk_object(obj: &Map<String, Value>) -> Result<VerifyingKey, CryptoError> {
    let kty = obj.get("kty").and_then(Value::as_str).unwrap_or("");
    let crv = obj.get("crv").and_then(Value::as_str).unwrap_or("");
    if kty != "OKP" || crv != "Ed25519" {
        return Err(CryptoError::InvalidPublicKey(format!(
            "unsupported JWK kty={kty:?} crv={crv:?}, expected OKP/Ed25519"
        )));
    }
    let x = obj
        .get("x")
        .and_then(Value::as_str)
        .ok_or_else(|| CryptoError::InvalidPublicKey("JWK missing 'x' field".to_string()))?;
    parse_raw_b64url_key(x)
}

fn parse_raw_b64url_key(b64: &str) -> Result<VerifyingKey, CryptoError> {
    let bytes = decode_b64url_flexible(b64)?;
    let arr: [u8; 32] = bytes.try_into().map_err(|_| {
        CryptoError::InvalidPublicKey("Ed25519 public key must be exactly 32 bytes".to_string())
    })?;
    VerifyingKey::from_bytes(&arr)
        .map_err(|err| CryptoError::InvalidPublicKey(format!("invalid Ed25519 point: {err}")))
}

fn parse_pem_key(pem: &str) -> Result<VerifyingKey, CryptoError> {
    let normalized = if !pem.contains('\n') && pem.contains("\\n") {
        pem.replace("\\n", "\n")
    } else {
        pem.to_string()
    };
    VerifyingKey::from_public_key_pem(&normalized)
        .map_err(|err| CryptoError::InvalidPublicKey(format!("invalid Ed25519 PEM: {err}")))
}

/// Parse `PEMA_AGENT_GATEWAY_PUBLIC_KEYS` (comma-separated) into Ed25519 verifying keys.
///
/// Each entry may be:
/// - Raw 32-byte base64url string (the `x` member of a JWK, with or without `=` padding)
/// - A JWK JSON object (`{"kty":"OKP","crv":"Ed25519","x":"..."}`) or JWKS (`{"keys":[...]}`)
/// - A SPKI PEM public key (`-----BEGIN PUBLIC KEY-----...-----END PUBLIC KEY-----`)
///
/// Empty/whitespace input returns an empty `Vec` (callers treat empty as gateway disabled -> 404 per L2).
pub fn parse_ed25519_public_keys(raw: &str) -> Result<Vec<VerifyingKey>, CryptoError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    let mut keys = Vec::new();
    for entry in split_key_entries(trimmed) {
        let part = entry.trim();
        if part.is_empty() {
            continue;
        }
        if part.starts_with("-----BEGIN") {
            keys.push(parse_pem_key(part)?);
        } else if part.starts_with('{') || part.starts_with('[') {
            let val: Value = serde_json::from_str(part).map_err(|err| {
                CryptoError::InvalidPublicKey(format!("invalid JWK JSON: {err}"))
            })?;
            match val {
                Value::Object(ref obj) => {
                    if let Some(arr) = obj.get("keys").and_then(Value::as_array) {
                        for item in arr {
                            let item_obj = item.as_object().ok_or_else(|| {
                                CryptoError::InvalidPublicKey(
                                    "JWKS keys entry must be an object".to_string(),
                                )
                            })?;
                            keys.push(parse_jwk_object(item_obj)?);
                        }
                    } else {
                        keys.push(parse_jwk_object(obj)?);
                    }
                }
                Value::Array(arr) => {
                    for item in arr {
                        let item_obj = item.as_object().ok_or_else(|| {
                            CryptoError::InvalidPublicKey(
                                "JWK array entry must be an object".to_string(),
                            )
                        })?;
                        keys.push(parse_jwk_object(item_obj)?);
                    }
                }
                _ => {
                    return Err(CryptoError::InvalidPublicKey(
                        "unexpected JSON value for public key".to_string(),
                    ));
                }
            }
        } else {
            keys.push(parse_raw_b64url_key(part)?);
        }
    }

    Ok(keys)
}

#[derive(Deserialize)]
struct JwtHeader {
    alg: String,
}

/// Verify an Ed25519 (`EdDSA`) JWT against a list of public keys, strictly checking signature,
/// `alg == "EdDSA"`, `aud`, optional `iss`, `exp`, optional `nbf`, and optional `max_lifetime_secs`.
pub fn verify_ed25519_jwt<T: DeserializeOwned>(
    token: &str,
    keys: &[VerifyingKey],
    expected_aud: &str,
    expected_iss: Option<&str>,
    leeway_secs: i64,
    max_lifetime_secs: Option<i64>,
    require_jti: bool,
    now: DateTime<Utc>,
) -> Result<T, CryptoError> {
    if keys.is_empty() {
        return Err(CryptoError::NoPublicKeys);
    }

    let mut parts = token.split('.');
    let (Some(header_b64), Some(payload_b64), Some(sig_b64), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(CryptoError::JwtVerify(
            "malformed JWT structure".to_string(),
        ));
    };

    let header_bytes = URL_SAFE_NO_PAD
        .decode(header_b64)
        .map_err(|err| CryptoError::JwtVerify(format!("invalid JWT header encoding: {err}")))?;
    let header: JwtHeader = serde_json::from_slice(&header_bytes)
        .map_err(|err| CryptoError::JwtVerify(format!("invalid JWT header JSON: {err}")))?;
    if header.alg != ALGORITHM {
        return Err(CryptoError::JwtVerify(format!(
            "unexpected JWT algorithm {:?}, expected EdDSA",
            header.alg
        )));
    }

    let sig_bytes = URL_SAFE_NO_PAD
        .decode(sig_b64)
        .map_err(|err| CryptoError::JwtVerify(format!("invalid JWT signature encoding: {err}")))?;
    let sig_arr: [u8; 64] = sig_bytes.try_into().map_err(|_| {
        CryptoError::JwtVerify("Ed25519 signature must be 64 bytes".to_string())
    })?;
    let signature = Signature::from_bytes(&sig_arr);

    let signing_input = format!("{header_b64}.{payload_b64}");
    let verified = keys
        .iter()
        .any(|vk| vk.verify_strict(signing_input.as_bytes(), &signature).is_ok());
    if !verified {
        return Err(CryptoError::JwtVerify(
            "invalid Ed25519 signature".to_string(),
        ));
    }

    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|err| CryptoError::JwtVerify(format!("invalid JWT payload encoding: {err}")))?;
    let raw_claims: Value = serde_json::from_slice(&payload_bytes)
        .map_err(|err| CryptoError::JwtVerify(format!("invalid JWT payload JSON: {err}")))?;
    let obj = raw_claims
        .as_object()
        .ok_or_else(|| CryptoError::JwtVerify("JWT payload must be a JSON object".to_string()))?;

    // Strict `aud` verification (rejects missing or mismatched audience, e.g. `pema-agent` vs `pema-agent-gateway`).
    let aud_val = obj
        .get("aud")
        .ok_or_else(|| CryptoError::JwtVerify("missing required 'aud' claim".to_string()))?;
    let aud_matches = match aud_val {
        Value::String(s) => s == expected_aud,
        Value::Array(arr) => arr.iter().any(|v| v.as_str() == Some(expected_aud)),
        _ => false,
    };
    if !aud_matches {
        return Err(CryptoError::JwtVerify(format!(
            "JWT audience does not match {expected_aud:?}"
        )));
    }

    // Strict `iss` verification when expected.
    if let Some(iss_expected) = expected_iss {
        let iss_actual = obj
            .get("iss")
            .and_then(Value::as_str)
            .ok_or_else(|| CryptoError::JwtVerify("missing required 'iss' claim".to_string()))?;
        if iss_actual != iss_expected {
            return Err(CryptoError::JwtVerify(format!(
                "JWT issuer mismatch: expected {iss_expected:?}"
            )));
        }
    }

    // Strict `exp` verification.
    let exp = extract_timestamp(obj, "exp")
        .ok_or_else(|| CryptoError::JwtVerify("missing or invalid 'exp' claim".to_string()))?;
    let now_ts = now.timestamp();
    if exp.saturating_add(leeway_secs) < now_ts {
        return Err(CryptoError::JwtVerify("JWT has expired".to_string()));
    }

    // Check `nbf` if present.
    if obj.contains_key("nbf") {
        let nbf = extract_timestamp(obj, "nbf")
            .ok_or_else(|| CryptoError::JwtVerify("invalid 'nbf' claim".to_string()))?;
        if now_ts.saturating_add(leeway_secs) < nbf {
            return Err(CryptoError::JwtVerify("JWT not yet valid".to_string()));
        }
    }

    // Check `iat` and maximum lifetime if configured.
    if let Some(max_life) = max_lifetime_secs {
        let iat = extract_timestamp(obj, "iat")
            .ok_or_else(|| CryptoError::JwtVerify("missing or invalid 'iat' claim".to_string()))?;
        let lifetime = exp.saturating_sub(iat);
        if lifetime < 0 || lifetime > max_life {
            return Err(CryptoError::JwtVerify(format!(
                "JWT lifetime {lifetime}s exceeds maximum {max_life}s"
            )));
        }
    }

    // Check `jti` if required.
    if require_jti {
        let jti = obj.get("jti").and_then(Value::as_str).unwrap_or("");
        if jti.is_empty() {
            return Err(CryptoError::JwtVerify(
                "missing or empty required 'jti' claim".to_string(),
            ));
        }
    }

    serde_json::from_value(raw_claims)
        .map_err(|err| CryptoError::JwtVerify(format!("JWT claims deserialization failed: {err}")))
}

fn extract_timestamp(obj: &Map<String, Value>, field: &str) -> Option<i64> {
    let val = obj.get(field)?;
    if let Some(i) = val.as_i64() {
        return Some(i);
    }
    val.as_f64()
        .filter(|f| f.is_finite())
        .map(|f| f as i64)
}

/// Verify an inbound `/api/v1/agent-gateway` Ed25519 JWT using `agent_gateway_auth.py` rules (L2):
/// - `alg == "EdDSA"`
/// - `iss == "pema-crm-signer"`
/// - `aud == "pema-agent-gateway"` (rejects `aud == "pema-agent"` and any other audience)
/// - requires `exp`, `iat`, `jti`
/// - `exp - iat <= 120s`, `leeway = 10s`
pub fn verify_agent_gateway_jwt(
    token: &str,
    keys: &[VerifyingKey],
    now: DateTime<Utc>,
) -> Result<AgentGatewayClaims, CryptoError> {
    verify_ed25519_jwt(
        token,
        keys,
        GATEWAY_AUDIENCE,
        Some(GATEWAY_ISSUER),
        GATEWAY_LEEWAY_SECS,
        Some(GATEWAY_MAX_LIFETIME_SECS),
        true,
        now,
    )
}
