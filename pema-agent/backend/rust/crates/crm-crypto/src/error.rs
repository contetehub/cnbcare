use thiserror::Error;

/// Unified error type for `crm-crypto` operations.
#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("password hashing failed: {0}")]
    PasswordHash(String),

    #[error("invalid encryption key: {0}")]
    InvalidKey(String),

    #[error("encryption failed: {0}")]
    Encrypt(String),

    #[error("decryption failed: {0}")]
    Decrypt(String),

    #[error("invalid encrypted payload: {0}")]
    InvalidPayload(String),

    #[error("invalid UTF-8 data: {0}")]
    InvalidUtf8(#[from] std::string::FromUtf8Error),

    #[error("invalid JWT secret: {0}")]
    InvalidJwtSecret(String),

    #[error("JWT encoding failed: {0}")]
    JwtEncode(String),

    #[error("JWT verification failed: {0}")]
    JwtVerify(String),

    #[error("forbidden token audience: {0}")]
    ForbiddenAudience(String),

    #[error("no public keys configured")]
    NoPublicKeys,

    #[error("invalid public key: {0}")]
    InvalidPublicKey(String),

    #[error("invalid signing key: {0}")]
    InvalidSigningKey(String),

    #[error("invalid media key")]
    InvalidMediaKey,

    #[error("media object not found: {0}")]
    MediaNotFound(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}
