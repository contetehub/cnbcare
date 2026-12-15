//! AES-256-GCM encryption compatible with Python `secretcipher`:
//! wire format `base64(iv[12 bytes] | auth_tag[16 bytes] | ciphertext)`.

use aes_gcm::{
    aead::{AeadInPlace, KeyInit},
    Aes256Gcm, Nonce, Tag,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use rand::RngCore;
use thiserror::Error;

pub const IV_BYTES: usize = 12;
pub const TAG_BYTES: usize = 16;

#[derive(Debug, Error)]
pub enum CipherError {
    #[error("encryption key must be 32 bytes (64 hex characters) for AES-256-GCM")]
    InvalidKey,
    #[error("invalid sealed payload")]
    InvalidPayload,
    #[error("decryption failed (wrong key or tampered payload)")]
    DecryptFailed,
    #[error("decrypted payload is not valid UTF-8")]
    InvalidUtf8,
}

fn parse_key(key_hex: &str) -> Result<[u8; 32], CipherError> {
    let raw = hex::decode(key_hex.trim()).map_err(|_| CipherError::InvalidKey)?;
    raw.try_into().map_err(|_| CipherError::InvalidKey)
}

/// Encrypts `plaintext` with a 64-char hex 256-bit key into `base64(iv | tag | ciphertext)`.
pub fn encrypt_with(key_hex: &str, plaintext: &str) -> Result<String, CipherError> {
    let key = parse_key(key_hex)?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| CipherError::InvalidKey)?;

    let mut iv = [0u8; IV_BYTES];
    rand::thread_rng().fill_bytes(&mut iv);
    let nonce = Nonce::from_slice(&iv);

    let mut buffer = plaintext.as_bytes().to_vec();
    let tag = cipher
        .encrypt_in_place_detached(nonce, b"", &mut buffer)
        .map_err(|_| CipherError::InvalidKey)?;

    let mut out = Vec::with_capacity(IV_BYTES + TAG_BYTES + buffer.len());
    out.extend_from_slice(&iv);
    out.extend_from_slice(tag.as_slice());
    out.extend_from_slice(&buffer);
    Ok(STANDARD.encode(out))
}

/// Decrypts a `base64(iv | tag | ciphertext)` payload sealed by `encrypt_with`.
pub fn decrypt_with(key_hex: &str, payload: &str) -> Result<String, CipherError> {
    let key = parse_key(key_hex)?;
    let raw = STANDARD
        .decode(payload.trim())
        .map_err(|_| CipherError::InvalidPayload)?;
    if raw.len() < IV_BYTES + TAG_BYTES {
        return Err(CipherError::InvalidPayload);
    }

    let (iv_slice, rest) = raw.split_at(IV_BYTES);
    let (tag_slice, ciphertext) = rest.split_at(TAG_BYTES);

    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| CipherError::InvalidKey)?;
    let nonce = Nonce::from_slice(iv_slice);
    let tag = Tag::from_slice(tag_slice);

    let mut buffer = ciphertext.to_vec();
    cipher
        .decrypt_in_place_detached(nonce, b"", &mut buffer, tag)
        .map_err(|_| CipherError::DecryptFailed)?;

    String::from_utf8(buffer).map_err(|_| CipherError::InvalidUtf8)
}

/// Masks a secret for display: `sk-ab...wxyz`, `***`, or `chưa cấu hình`.
pub fn mask_secret(value: &str) -> String {
    if value.is_empty() {
        return "chưa cấu hình".to_string();
    }
    let chars: Vec<char> = value.chars().collect();
    if chars.len() < 18 {
        return "***".to_string();
    }
    let head: String = chars[..5].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}...{tail}")
}
