//! Secrets of the hub at rest: AES-256-GCM with a key derived from the CRM's `jwt_secret`.
//!
//! Sealed form: `base64(iv[12] | tag[16] | ciphertext)`, key `SHA-256(jwt_secret + ":hub-secret")`.

use std::hint::black_box;

use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce, Tag};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};
use thiserror::Error;

const IV_LEN: usize = 12;
const TAG_LEN: usize = 16;
const MASK: &str = "••••";
/// Values shorter than this are masked whole: four visible characters would give away too much of them.
const MIN_LEN_WITH_TAIL: usize = 8;
const TAIL_LEN: usize = 4;

/// Why a hub secret could not be sealed or opened. Never carries the secret or the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum HubSecretError {
    #[error("the server secret is not set")]
    MissingKey,
    #[error("the hub secret could not be encrypted")]
    Encrypt,
    #[error("the stored hub secret is malformed")]
    InvalidFormat,
    #[error("the stored hub secret could not be decrypted with the current server secret")]
    Decrypt,
}

fn cipher(jwt_secret: &str) -> Result<Aes256Gcm, HubSecretError> {
    if jwt_secret.is_empty() {
        return Err(HubSecretError::MissingKey);
    }
    let mut hasher = Sha256::new();
    hasher.update(jwt_secret.as_bytes());
    hasher.update(b":hub-secret");
    let key = hasher.finalize();
    Aes256Gcm::new_from_slice(key.as_slice()).map_err(|_| HubSecretError::MissingKey)
}

/// Encrypt `plain` for storage in a `*_cipher` column.
pub fn seal_hub_secret(jwt_secret: &str, plain: &str) -> Result<String, HubSecretError> {
    let cipher = cipher(jwt_secret)?;
    let mut iv = [0u8; IV_LEN];
    OsRng.fill_bytes(&mut iv);
    let mut data = plain.as_bytes().to_vec();
    let tag = cipher
        .encrypt_in_place_detached(Nonce::from_slice(&iv), b"", &mut data)
        .map_err(|_| HubSecretError::Encrypt)?;

    let mut sealed = Vec::with_capacity(IV_LEN + TAG_LEN + data.len());
    sealed.extend_from_slice(&iv);
    sealed.extend_from_slice(tag.as_slice());
    sealed.extend_from_slice(&data);
    Ok(STANDARD.encode(sealed))
}

/// Decrypt a value written by [`seal_hub_secret`].
pub fn open_hub_secret(jwt_secret: &str, sealed: &str) -> Result<String, HubSecretError> {
    let cipher = cipher(jwt_secret)?;
    let raw = STANDARD
        .decode(sealed.trim())
        .map_err(|_| HubSecretError::InvalidFormat)?;
    if raw.len() < IV_LEN + TAG_LEN {
        return Err(HubSecretError::InvalidFormat);
    }
    let (iv, rest) = raw.split_at(IV_LEN);
    let (tag, ciphertext) = rest.split_at(TAG_LEN);
    let mut data = ciphertext.to_vec();
    cipher
        .decrypt_in_place_detached(
            Nonce::from_slice(iv),
            b"",
            &mut data,
            Tag::from_slice(tag),
        )
        .map_err(|_| HubSecretError::Decrypt)?;
    String::from_utf8(data).map_err(|_| HubSecretError::InvalidFormat)
}

/// `••••` and the last four characters; only `••••` for a short value, nothing for an empty one.
pub fn mask_tail(value: &str) -> String {
    let chars: Vec<char> = value.trim().chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    if chars.len() < MIN_LEN_WITH_TAIL {
        return MASK.to_string();
    }
    let tail: String = chars[chars.len() - TAIL_LEN..].iter().collect();
    format!("{MASK}{tail}")
}

/// Compare two byte strings without stopping at the first difference. Only their lengths may leak.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let diff = a
        .iter()
        .zip(b)
        .fold(0u8, |acc, (x, y)| black_box(acc | (x ^ y)));
    black_box(diff) == 0
}
