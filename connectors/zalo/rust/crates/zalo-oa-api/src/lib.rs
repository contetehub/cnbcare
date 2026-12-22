pub mod client;
pub mod parser;
pub mod signature;
pub mod token;

pub use client::{OaProfile, ZaloOaClient, DEFAULT_OA_API_BASE, OA_MAX_TEXT_CHARS};
pub use parser::{
    extract_oa_webhook_timestamp, oa_timestamp_age_s, oa_webhook_to_zalo_inbound, parse_oa_webhook,
    OaMediaAttachment, ParsedOaWebhook,
};
pub use signature::{
    compute_oa_webhook_mac, verify_oa_webhook_signature, OaStoredCredentials, OA_MAC_PREFIX,
    OA_SIGNATURE_HEADER,
};
pub use token::{
    OaApiError, OaTokenManager, PersistCredentialsFn, DEFAULT_OAUTH_URL, REFRESH_EARLY_SECS,
};
