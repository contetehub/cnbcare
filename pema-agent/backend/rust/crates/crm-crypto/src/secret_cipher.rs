//! AES-256-GCM secret encryption compatible with `packages/secret-cipher/src/secretcipher/__init__.py`
//! and Node's `secret-cipher-core.ts`.
//!
//! Wire format: `base64(iv[12] | tag[16] | ciphertext)`.

use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce, Tag};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use rand::rngs::OsRng;
use rand::RngCore;

use crate::error::CryptoError;

/// Nonce / IV length in bytes (96-bit GCM IV).
pub const IV_BYTES: usize = 12;

/// GCM authentication tag length in bytes (128-bit tag).
pub const TAG_BYTES: usize = 16;

fn decode_key(key_hex: &str) -> Result<[u8; 32], CryptoError> {
    let raw = hex::decode(key_hex).map_err(|err| CryptoError::InvalidKey(err.to_string()))?;
    let key: [u8; 32] = raw.try_into().map_err(|_| {
        CryptoError::InvalidKey(
            "encryption key must be 32 bytes (64 hex characters) for AES-256-GCM".to_string(),
        )
    })?;
    Ok(key)
}

/// Encrypt `plaintext` with a 32-byte hex key using AES-256-GCM.
///
/// Output is standard Base64 of `iv[12] || tag[16] || ciphertext`.
pub fn encrypt_with(key_hex: &str, plaintext: &str) -> Result<String, CryptoError> {
    let key = decode_key(key_hex)?;
    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|err| CryptoError::InvalidKey(err.to_string()))?;

    let mut iv = [0u8; IV_BYTES];
    OsRng.fill_bytes(&mut iv);
    let nonce = Nonce::from_slice(&iv);

    let mut buffer = plaintext.as_bytes().to_vec();
    let tag = cipher
        .encrypt_in_place_detached(nonce, b"", &mut buffer)
        .map_err(|err| CryptoError::Encrypt(err.to_string()))?;

    let mut wire = Vec::with_capacity(IV_BYTES + TAG_BYTES + buffer.len());
    wire.extend_from_slice(&iv);
    wire.extend_from_slice(tag.as_slice());
    wire.extend_from_slice(&buffer);

    Ok(BASE64_STANDARD.encode(&wire))
}

/// Decrypt a `base64(iv[12] | tag[16] | ciphertext)` payload with a 32-byte hex key.
pub fn decrypt_with(key_hex: &str, payload: &str) -> Result<String, CryptoError> {
    let key = decode_key(key_hex)?;
    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|err| CryptoError::InvalidKey(err.to_string()))?;

    let raw = BASE64_STANDARD
        .decode(payload)
        .map_err(|err| CryptoError::InvalidPayload(err.to_string()))?;

    if raw.len() < IV_BYTES + TAG_BYTES {
        return Err(CryptoError::InvalidPayload(
            "payload shorter than IV + GCM tag".to_string(),
        ));
    }

    let iv = &raw[..IV_BYTES];
    let tag_bytes = &raw[IV_BYTES..IV_BYTES + TAG_BYTES];
    let mut buffer = raw[IV_BYTES + TAG_BYTES..].to_vec();

    let nonce = Nonce::from_slice(iv);
    let tag = Tag::from_slice(tag_bytes);

    cipher
        .decrypt_in_place_detached(nonce, b"", &mut buffer, tag)
        .map_err(|_| CryptoError::Decrypt("invalid authentication tag or key".to_string()))?;

    Ok(String::from_utf8(buffer)?)
}

/// Mask a secret for UI/log display: `"sk-ab...wxyz"`.
pub fn mask_secret(value: &str) -> String {
    if value.is_empty() {
        return "chưa cấu hình".to_string();
    }
    let char_count = value.chars().count();
    if char_count < 18 {
        return "***".to_string();
    }
    let prefix: String = value.chars().take(5).collect();
    let suffix: String = value
        .chars()
        .skip(char_count.saturating_sub(4))
        .collect();
    format!("{prefix}...{suffix}")
}
