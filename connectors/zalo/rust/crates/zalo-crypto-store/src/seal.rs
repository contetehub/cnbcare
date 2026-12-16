use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use aes::Aes128;
use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine;
use cipher::block_padding::Pkcs7;
use cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use hmac::{Hmac, Mac};
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};

type HmacSha256 = Hmac<Sha256>;
type Aes128CbcEnc = cbc::Encryptor<Aes128>;
type Aes128CbcDec = cbc::Decryptor<Aes128>;

const FERNET_VERSION: u8 = 0x80;
const MIN_TOKEN_BYTES: usize = 1 + 8 + 16 + 16 + 32;
const INVALID_TOKEN_MSG: &str = "the sealed text does not open with this key";

#[derive(Clone)]
pub struct Seal {
    signing_key: [u8; 16],
    encryption_key: [u8; 16],
}

impl fmt::Debug for Seal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Seal").finish_non_exhaustive()
    }
}

impl Seal {
    pub fn new(secret_key: &str) -> Result<Self, String> {
        if secret_key.is_empty() {
            return Err("ZALO_SECRET_KEY is empty".to_string());
        }
        let digest = Sha256::digest(secret_key.as_bytes());
        let mut signing_key = [0u8; 16];
        let mut encryption_key = [0u8; 16];
        signing_key.copy_from_slice(&digest[0..16]);
        encryption_key.copy_from_slice(&digest[16..32]);
        Ok(Self {
            signing_key,
            encryption_key,
        })
    }

    pub fn encrypt(&self, text: &str) -> String {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let mut iv = [0u8; 16];
        OsRng.fill_bytes(&mut iv);

        let encryptor = Aes128CbcEnc::new(&self.encryption_key.into(), &iv.into());
        let ciphertext = encryptor.encrypt_padded_vec_mut::<Pkcs7>(text.as_bytes());

        let mut token = Vec::with_capacity(1 + 8 + 16 + ciphertext.len() + 32);
        token.push(FERNET_VERSION);
        token.extend_from_slice(&timestamp.to_be_bytes());
        token.extend_from_slice(&iv);
        token.extend_from_slice(&ciphertext);

        let mut mac =
            HmacSha256::new_from_slice(&self.signing_key).expect("HMAC accepts 16-byte key");
        mac.update(&token);
        let tag = mac.finalize().into_bytes();
        token.extend_from_slice(&tag);

        URL_SAFE.encode(&token)
    }

    pub fn decrypt(&self, sealed: &str) -> Result<String, String> {
        if !sealed.is_ascii() {
            return Err(INVALID_TOKEN_MSG.to_string());
        }
        let raw = URL_SAFE
            .decode(sealed.as_bytes())
            .or_else(|_| URL_SAFE_NO_PAD.decode(sealed.as_bytes()))
            .map_err(|_| INVALID_TOKEN_MSG.to_string())?;

        if raw.len() < MIN_TOKEN_BYTES || raw[0] != FERNET_VERSION {
            return Err(INVALID_TOKEN_MSG.to_string());
        }

        let mac_offset = raw.len() - 32;
        let payload = &raw[..mac_offset];
        let received_hmac = &raw[mac_offset..];
        let iv = &raw[9..25];
        let ciphertext = &raw[25..mac_offset];

        if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
            return Err(INVALID_TOKEN_MSG.to_string());
        }

        let mut mac =
            HmacSha256::new_from_slice(&self.signing_key).map_err(|_| INVALID_TOKEN_MSG.to_string())?;
        mac.update(payload);
        mac.verify_slice(received_hmac)
            .map_err(|_| INVALID_TOKEN_MSG.to_string())?;

        let decryptor = Aes128CbcDec::new_from_slices(&self.encryption_key, iv)
            .map_err(|_| INVALID_TOKEN_MSG.to_string())?;
        let plaintext = decryptor
            .decrypt_padded_vec_mut::<Pkcs7>(ciphertext)
            .map_err(|_| INVALID_TOKEN_MSG.to_string())?;

        String::from_utf8(plaintext).map_err(|_| INVALID_TOKEN_MSG.to_string())
    }
}
