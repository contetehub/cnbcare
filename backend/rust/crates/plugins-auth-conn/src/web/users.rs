//! Dashboard accounts, scrypt password hashing (100% wire-compatible with Python
//! `hashlib.scrypt` records in `agent_rt.agent_plugin_record`), API keys (`pak_<id>_<secret>`),
//! and sealed JWT signing key management.

use std::sync::OnceLock;

use agent_proto::{PluginContext, Principal};
use anyhow::Context;
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use chrono::{DateTime, Utc};
use rand::RngCore;
use scrypt::Params;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use crate::web::tokens;

pub const USER_PREFIX: &str = "user:";
pub const API_KEY_PREFIX_STORAGE: &str = "api-key:";
pub const SIGNING_KEY_STORAGE: &str = "signing-key";
pub const API_KEY_TOKEN_PREFIX: &str = "pak_";

pub const SCRYPT_N: u64 = 16_384; // 2^14
pub const SCRYPT_LOG_N: u8 = 14;
pub const SCRYPT_R: u32 = 8;
pub const SCRYPT_P: u32 = 1;
pub const SCRYPT_DKLEN: usize = 32;

const MAX_API_KEYS_LIST: usize = 1000;

fn default_token_version() -> i64 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub email: String,
    pub password: String,
    pub created_at: DateTime<Utc>,
    #[serde(default = "default_token_version")]
    pub token_version: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiKey {
    pub id: String,
    pub name: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredApiKey {
    id: String,
    name: String,
    created_at: DateTime<Utc>,
    digest: String,
}

pub fn normal_email(email: &str) -> String {
    email.trim().to_ascii_lowercase()
}

pub fn sha256_hex(secret: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(secret.as_bytes());
    hex::encode(hasher.finalize())
}

/// Constant-time byte slice equality check.
pub(crate) fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

/// Hashes a password in the exact `scrypt$<N>$<r>$<p>$<salt_b64>$<digest_b64>` format
/// used by the Python `web` plugin (`N=16384`, `r=8`, `p=1`, 16-byte random salt, 32-byte digest).
pub fn hash_password(password: &str) -> anyhow::Result<String> {
    let mut salt = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut salt);

    let params = Params::new(SCRYPT_LOG_N, SCRYPT_R, SCRYPT_P, SCRYPT_DKLEN)
        .map_err(|e| anyhow::anyhow!("invalid scrypt params: {e}"))?;
    let mut digest = [0u8; SCRYPT_DKLEN];
    scrypt::scrypt(password.as_bytes(), &salt, &params, &mut digest)
        .map_err(|e| anyhow::anyhow!("scrypt hashing failed: {e}"))?;

    let salt_b64 = STANDARD.encode(salt);
    let digest_b64 = STANDARD.encode(digest);
    Ok(format!(
        "scrypt${SCRYPT_N}${SCRYPT_R}${SCRYPT_P}${salt_b64}${digest_b64}"
    ))
}

/// Verifies `password` against a stored `scrypt$<N>$<r>$<p>$<salt_b64>$<digest_b64>` hash
/// using dynamic `N` (`log_n = N.trailing_zeros()`), `r`, `p` and constant-time digest comparison.
pub fn password_matches(password: &str, stored: &str) -> bool {
    let mut parts = stored.split('$');
    let (Some(kind), Some(n_str), Some(r_str), Some(p_str), Some(salt_b64), Some(digest_b64), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return false;
    };

    if kind != "scrypt" {
        return false;
    }

    let Ok(n) = n_str.parse::<u64>() else {
        return false;
    };
    if !n.is_power_of_two() {
        return false;
    }
    let log_n = n.trailing_zeros() as u8;

    let Ok(r) = r_str.parse::<u32>() else {
        return false;
    };
    let Ok(p) = p_str.parse::<u32>() else {
        return false;
    };
    let Ok(salt) = STANDARD.decode(salt_b64) else {
        return false;
    };
    let Ok(expected) = STANDARD.decode(digest_b64) else {
        return false;
    };
    if expected.is_empty() {
        return false;
    }

    let Ok(params) = Params::new(log_n, r, p, expected.len()) else {
        return false;
    };
    let mut given = vec![0u8; expected.len()];
    if scrypt::scrypt(password.as_bytes(), &salt, &params, &mut given).is_err() {
        return false;
    }

    ct_eq(&given, &expected)
}

fn dummy_hash() -> &'static str {
    static DUMMY: OnceLock<String> = OnceLock::new();
    DUMMY.get_or_init(|| {
        let mut raw = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut raw);
        let secret = URL_SAFE_NO_PAD.encode(raw);
        hash_password(&secret).expect("scrypt dummy hash must succeed")
    })
}

async fn hash_password_async(password: String) -> anyhow::Result<String> {
    tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .context("scrypt worker task failed")?
}

async fn verify_password_async(password: String, stored: String) -> bool {
    tokio::task::spawn_blocking(move || password_matches(&password, &stored))
        .await
        .unwrap_or(false)
}

/// Manages dashboard users, API keys, and the sealed JWT signing key inside `ctx.storage`.
pub struct Directory {
    ctx: PluginContext,
    signing_key_cache: Mutex<Option<String>>,
    setup_lock: Mutex<()>,
}

impl Directory {
    pub fn new(ctx: PluginContext) -> Self {
        Self {
            ctx,
            signing_key_cache: Mutex::new(None),
            setup_lock: Mutex::new(()),
        }
    }

    pub async fn has_users(&self) -> anyhow::Result<bool> {
        let rows = self.ctx.storage.list(USER_PREFIX, 1).await?;
        Ok(!rows.is_empty())
    }

    /// Creates the first admin account; returns `Ok(None)` once any account already exists.
    pub async fn create_owner(
        &self,
        email: &str,
        password: &str,
        now: DateTime<Utc>,
    ) -> anyhow::Result<Option<User>> {
        let _guard = self.setup_lock.lock().await;
        if self.has_users().await? {
            return Ok(None);
        }
        let hashed = hash_password_async(password.to_string()).await?;
        let user = User {
            email: normal_email(email),
            password: hashed,
            created_at: now,
            token_version: 1,
        };
        self.save_user(&user).await?;
        Ok(Some(user))
    }

    pub async fn user(&self, email: &str) -> anyhow::Result<Option<User>> {
        let key = format!("{USER_PREFIX}{}", normal_email(email));
        let Some(val) = self.ctx.storage.get(&key).await? else {
            return Ok(None);
        };
        let user: User = serde_json::from_value(val).context("invalid stored user record")?;
        Ok(Some(user))
    }

    /// Checks email and password; unknown emails run a dummy scrypt hash to prevent timing leaks.
    pub async fn check_login(&self, email: &str, password: &str) -> anyhow::Result<Option<User>> {
        let user = self.user(email).await?;
        let stored = match &user {
            Some(u) => u.password.clone(),
            None => dummy_hash().to_string(),
        };
        let matched = verify_password_async(password.to_string(), stored).await;
        if matched {
            Ok(user)
        } else {
            Ok(None)
        }
    }

    pub async fn set_password(&self, user: &User, new_password: &str) -> anyhow::Result<User> {
        let hashed = hash_password_async(new_password.to_string()).await?;
        let updated = User {
            email: user.email.clone(),
            password: hashed,
            created_at: user.created_at,
            token_version: user.token_version + 1,
        };
        self.save_user(&updated).await?;
        Ok(updated)
    }

    pub async fn api_keys(&self) -> anyhow::Result<Vec<ApiKey>> {
        let rows = self
            .ctx
            .storage
            .list(API_KEY_PREFIX_STORAGE, MAX_API_KEYS_LIST)
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for (_, value) in rows {
            if let Ok(stored) = serde_json::from_value::<StoredApiKey>(value) {
                out.push(ApiKey {
                    id: stored.id,
                    name: stored.name,
                    created_at: stored.created_at,
                });
            }
        }
        Ok(out)
    }

    /// Creates a new `pak_<id>_<secret>` API key; stores only the SHA-256 hex digest of `<secret>`.
    pub async fn create_api_key(
        &self,
        name: &str,
        now: DateTime<Utc>,
    ) -> anyhow::Result<(ApiKey, String)> {
        let mut id_bytes = [0u8; 6];
        let mut secret_bytes = [0u8; 32];
        {
            let mut rng = rand::thread_rng();
            rng.fill_bytes(&mut id_bytes);
            rng.fill_bytes(&mut secret_bytes);
        }

        let key_id = hex::encode(id_bytes);
        let secret = URL_SAFE_NO_PAD.encode(secret_bytes);
        let stored = StoredApiKey {
            id: key_id.clone(),
            name: name.to_string(),
            created_at: now,
            digest: sha256_hex(&secret),
        };
        let storage_key = format!("{API_KEY_PREFIX_STORAGE}{key_id}");
        self.ctx
            .storage
            .put(&storage_key, &serde_json::to_value(&stored)?)
            .await?;

        let meta = ApiKey {
            id: key_id.clone(),
            name: name.to_string(),
            created_at: now,
        };
        let full_token = format!("{API_KEY_TOKEN_PREFIX}{key_id}_{secret}");
        Ok((meta, full_token))
    }

    pub async fn delete_api_key(&self, key_id: &str) -> anyhow::Result<bool> {
        let storage_key = format!("{API_KEY_PREFIX_STORAGE}{key_id}");
        self.ctx.storage.delete(&storage_key).await
    }

    pub async fn api_key_principal(&self, token: &str) -> anyhow::Result<Option<Principal>> {
        let Some(rest) = token.strip_prefix(API_KEY_TOKEN_PREFIX) else {
            return Ok(None);
        };
        let Some((key_id, secret)) = rest.split_once('_') else {
            return Ok(None);
        };
        if key_id.is_empty() || secret.is_empty() || key_id.len() > 32 {
            return Ok(None);
        }
        let storage_key = format!("{API_KEY_PREFIX_STORAGE}{key_id}");
        let Some(found) = self.ctx.storage.get(&storage_key).await? else {
            return Ok(None);
        };
        let stored: StoredApiKey = match serde_json::from_value(found) {
            Ok(s) => s,
            Err(_) => return Ok(None),
        };
        let computed = sha256_hex(secret);
        if !ct_eq(computed.as_bytes(), stored.digest.as_bytes()) {
            return Ok(None);
        }
        Ok(Some(Principal {
            subject: format!("apikey:{key_id}"),
            scopes: vec!["chat".to_string()],
        }))
    }

    /// Loads or lazily generates a 32-byte signing key sealed under `"signing-key"`.
    pub async fn signing_key(&self) -> anyhow::Result<String> {
        let mut cache = self.signing_key_cache.lock().await;
        if let Some(existing) = cache.as_ref() {
            return Ok(existing.clone());
        }

        let sealed = match self.ctx.storage.get(SIGNING_KEY_STORAGE).await? {
            Some(Value::String(s)) if !s.is_empty() => s,
            _ => {
                let mut raw = [0u8; 32];
                rand::thread_rng().fill_bytes(&mut raw);
                let generated = URL_SAFE_NO_PAD.encode(raw);
                let sealed_str = self.ctx.encrypt(&generated)?;
                self.ctx
                    .storage
                    .put(SIGNING_KEY_STORAGE, &Value::String(sealed_str.clone()))
                    .await?;
                sealed_str
            }
        };

        let decrypted = self.ctx.decrypt(&sealed)?;
        *cache = Some(decrypted.clone());
        Ok(decrypted)
    }

    /// Validates a 3-part HS256 JWT and verifies the user exists with matching `token_version`.
    pub async fn authenticate_jwt(&self, token: &str) -> anyhow::Result<Option<User>> {
        if token.matches('.').count() != 2 {
            return Ok(None);
        }
        let key = self.signing_key().await?;
        let Some((email, version)) = tokens::read(&key, token) else {
            return Ok(None);
        };
        let Some(user) = self.user(&email).await? else {
            return Ok(None);
        };
        if user.token_version != version {
            return Ok(None);
        }
        Ok(Some(user))
    }

    async fn save_user(&self, user: &User) -> anyhow::Result<()> {
        let key = format!("{USER_PREFIX}{}", user.email);
        let value = serde_json::to_value(user)?;
        self.ctx.storage.put(&key, &value).await
    }
}
