//! Password hashing for `clinic.user_account.password_hash` (Argon2id).
//!
//! Ported 1:1 from `apps/api/pema/clinic/rbac/passwords.py`.
//! Default parameters match `argon2-cffi` (RFC 9106 low-memory profile):
//! `Argon2id v0x13`, `m=65536` (64 MiB), `t=3`, `p=4`, `hash_len=32`, `salt_len=16`.

use std::sync::OnceLock;

use argon2::password_hash::SaltString;
use argon2::{Algorithm, Argon2, Params, PasswordHash, PasswordHasher, PasswordVerifier, Version};
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};

use crate::error::CryptoError;

/// Minimum password length floor (matches Python `MIN_PASSWORD_LENGTH = 8`).
pub const MIN_PASSWORD_LENGTH: usize = 8;

/// Default RFC 9106 low-memory profile parameters matching Python `argon2-cffi`.
pub const DEFAULT_MEMORY_COST_KIB: u32 = 65_536;
pub const DEFAULT_TIME_COST: u32 = 3;
pub const DEFAULT_PARALLELISM: u32 = 4;
pub const DEFAULT_HASH_LEN: usize = 32;
pub const DEFAULT_SALT_LEN: usize = 16;

fn default_argon2() -> Argon2<'static> {
    let params = Params::new(
        DEFAULT_MEMORY_COST_KIB,
        DEFAULT_TIME_COST,
        DEFAULT_PARALLELISM,
        Some(DEFAULT_HASH_LEN),
    )
    .expect("default argon2 parameters are valid");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

fn generate_salt() -> Result<SaltString, CryptoError> {
    let mut salt_bytes = [0u8; DEFAULT_SALT_LEN];
    OsRng.fill_bytes(&mut salt_bytes);
    SaltString::encode_b64(&salt_bytes).map_err(|err| CryptoError::PasswordHash(err.to_string()))
}

/// Produce an Argon2id PHC string with a fresh random 16-byte salt using default production parameters.
pub fn hash_password(plain: &str) -> Result<String, CryptoError> {
    let salt = generate_salt()?;
    default_argon2()
        .hash_password(plain.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|err| CryptoError::PasswordHash(err.to_string()))
}

/// Produce an Argon2id PHC string with optional custom `time_cost` / `memory_cost` (in KiB).
/// Mirrors Python `hash_password(plain, *, time_cost=None, memory_cost=None)`.
pub fn hash_password_with_params(
    plain: &str,
    time_cost: Option<u32>,
    memory_cost: Option<u32>,
) -> Result<String, CryptoError> {
    if time_cost.is_none() && memory_cost.is_none() {
        return hash_password(plain);
    }
    let t = time_cost.unwrap_or(2);
    let m = memory_cost.unwrap_or(DEFAULT_MEMORY_COST_KIB);
    let params = Params::new(m, t, DEFAULT_PARALLELISM, Some(DEFAULT_HASH_LEN))
        .map_err(|err| CryptoError::PasswordHash(err.to_string()))?;
    let hasher = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let salt = generate_salt()?;
    hasher
        .hash_password(plain.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|err| CryptoError::PasswordHash(err.to_string()))
}

/// Constant-time password verification.
///
/// Returns `true` only for a matching password. Missing, empty, corrupt, or foreign-format hashes
/// cleanly return `false` without panicking and never fall back to weaker schemes.
pub fn verify_password(stored_hash: Option<&str>, plain: &str) -> bool {
    let Some(raw_hash) = stored_hash else {
        return false;
    };
    if raw_hash.is_empty() {
        return false;
    }
    let Ok(parsed) = PasswordHash::new(raw_hash) else {
        return false;
    };
    default_argon2()
        .verify_password(plain.as_bytes(), &parsed)
        .is_ok()
}

/// Returns `true` when `stored_hash` is a valid Argon2 PHC string whose parameters differ from
/// the current default profile. Returns `false` for invalid/unparseable hashes (matching Python).
pub fn needs_rehash(stored_hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(stored_hash) else {
        return false;
    };

    if parsed.algorithm.as_str() != Algorithm::Argon2id.as_str() {
        return true;
    }
    if parsed.version != Some(u32::from(Version::V0x13)) {
        return true;
    }

    let Ok(params) = Params::try_from(&parsed) else {
        return false;
    };

    let output_len_mismatch = parsed
        .hash
        .map(|h| h.len() != DEFAULT_HASH_LEN)
        .unwrap_or(true);

    params.m_cost() != DEFAULT_MEMORY_COST_KIB
        || params.t_cost() != DEFAULT_TIME_COST
        || params.p_cost() != DEFAULT_PARALLELISM
        || output_len_mismatch
}

static DUMMY_HASH: OnceLock<String> = OnceLock::new();

/// Run one Argon2id verification against a throw-away hash so an unknown email costs the same
/// CPU time as a wrong password (mitigating user enumeration through timing).
pub fn burn_verification_time(plain: &str) {
    let dummy = DUMMY_HASH.get_or_init(|| {
        hash_password("dummy-password-for-timing-only")
            .expect("dummy argon2id hash generation must succeed")
    });
    let _ = verify_password(Some(dummy.as_str()), plain);
}

/// SHA-256 hex fingerprint of the stored password hash so a password change invalidates older sessions.
pub fn fingerprint(stored_hash: Option<&str>) -> String {
    let digest = Sha256::digest(stored_hash.unwrap_or("").as_bytes());
    hex::encode(digest)
}
