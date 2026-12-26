use std::fmt;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine;
use rand::rngs::OsRng;
use rand::RngCore;

use crate::error::{StoreError, StoreResult};

const IV_BYTES: usize = 12;
const TAG_BYTES: usize = 16;

/// AES-256-GCM boxes stored as `base64(iv[12] | tag[16] | ciphertext)`.
#[derive(Clone)]
pub(crate) struct Seal(Aes256Gcm);

impl fmt::Debug for Seal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Seal(..)")
    }
}

impl Seal {
    pub(crate) fn new(secret_key: &str) -> anyhow::Result<Self> {
        let key = key_bytes(secret_key.trim()).ok_or_else(|| {
            anyhow::anyhow!("HUB_SECRET_KEY must be 32 bytes as base64/base64url, or 64 hex digits")
        })?;
        let cipher = Aes256Gcm::new_from_slice(&key)
            .map_err(|_| anyhow::anyhow!("HUB_SECRET_KEY must be 32 bytes"))?;
        Ok(Self(cipher))
    }

    pub(crate) fn seal(&self, text: &str) -> StoreResult<String> {
        let mut iv = [0u8; IV_BYTES];
        OsRng.fill_bytes(&mut iv);
        let sealed = self
            .0
            .encrypt(Nonce::from_slice(&iv), text.as_bytes())
            .map_err(|_| StoreError::Secret)?;
        let (ciphertext, tag) = sealed.split_at(sealed.len() - TAG_BYTES);
        let mut packed = Vec::with_capacity(IV_BYTES + sealed.len());
        packed.extend_from_slice(&iv);
        packed.extend_from_slice(tag);
        packed.extend_from_slice(ciphertext);
        Ok(STANDARD.encode(packed))
    }

    pub(crate) fn open(&self, packed: &str) -> StoreResult<String> {
        let raw = STANDARD.decode(packed).map_err(|_| StoreError::Secret)?;
        if raw.len() < IV_BYTES + TAG_BYTES {
            return Err(StoreError::Secret);
        }
        let (iv, rest) = raw.split_at(IV_BYTES);
        let (tag, ciphertext) = rest.split_at(TAG_BYTES);
        let mut sealed = Vec::with_capacity(rest.len());
        sealed.extend_from_slice(ciphertext);
        sealed.extend_from_slice(tag);
        let plain = self
            .0
            .decrypt(Nonce::from_slice(iv), sealed.as_slice())
            .map_err(|_| StoreError::Secret)?;
        String::from_utf8(plain).map_err(|_| StoreError::Secret)
    }

    pub(crate) fn seal_opt(&self, text: Option<&str>) -> StoreResult<Option<String>> {
        text.filter(|t| !t.is_empty())
            .map(|t| self.seal(t))
            .transpose()
    }

    pub(crate) fn open_opt(&self, packed: Option<&str>) -> StoreResult<Option<String>> {
        packed.map(|p| self.open(p)).transpose()
    }
}

fn key_bytes(text: &str) -> Option<Vec<u8>> {
    if text.len() == 64 {
        return hex::decode(text).ok();
    }
    [&STANDARD, &STANDARD_NO_PAD, &URL_SAFE, &URL_SAFE_NO_PAD]
        .into_iter()
        .find_map(|engine| engine.decode(text).ok().filter(|key| key.len() == 32))
}
