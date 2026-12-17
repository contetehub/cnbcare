//! Cryptographic, JWT, media storage/signing, and Vietnamese normalization primitives for Pema CRM.
//!
//! Zero internal crate dependencies.

pub mod agent_token;
pub mod error;
pub mod media_signing;
pub mod media_storage;
pub mod passwords;
pub mod secret_cipher;
pub mod session_jwt;
pub mod text;

pub use agent_token::{
    compute_jwk_thumbprint, load_or_create_key, mint_agent_event_token, mint_agent_token,
    parse_ed25519_public_keys, verify_agent_gateway_jwt, verify_ed25519_jwt, AgentEventTokenClaims,
    AgentGatewayClaims, AgentTokenSubject, AudienceClaim, PublicJwk, SigningKey,
    StaffAgentTokenClaims,
};
pub use error::CryptoError;
pub use media_signing::{expiry_for, matches_signature, sign_upload, verify_upload, UPLOAD_TTL_SECONDS};
pub use media_storage::{
    check_key, InMemoryMediaStorage, LocalVolumeMediaStorage, MediaStorage, DEFAULT_MEDIA_SUBDIR,
    MAX_KEY_LENGTH,
};
pub use passwords::{
    burn_verification_time, fingerprint, hash_password, hash_password_with_params, needs_rehash,
    verify_password, MIN_PASSWORD_LENGTH,
};
pub use secret_cipher::{decrypt_with, encrypt_with, mask_secret, IV_BYTES, TAG_BYTES};
pub use session_jwt::{
    decode_session_jwt, encode_session_jwt, SessionJwtClaims, MIN_JWT_SECRET_CHARS,
    SESSION_COOKIE_NAME,
};
pub use text::{bo_dau_tieng_viet, normalize_vn_phone};
