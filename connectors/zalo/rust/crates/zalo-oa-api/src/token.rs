use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::{HeaderValue, CONTENT_TYPE};
use tokio::sync::{Mutex, RwLock};

use crate::signature::OaStoredCredentials;

pub const DEFAULT_OAUTH_URL: &str = "https://oauth.zaloapp.com/v4/oa/access_token";
pub const REFRESH_EARLY_SECS: i64 = 300;

const DEFAULT_EXPIRES_IN_SECS: i64 = 90_000;
const HTTP_TIMEOUT_SECS: u64 = 20;

pub type PersistCredentialsFn = Arc<
    dyn Fn(OaStoredCredentials) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>>
        + Send
        + Sync,
>;

#[derive(Debug, Clone, thiserror::Error)]
pub enum OaApiError {
    #[error("oauth refresh failed ({code:?}): {message}")]
    OAuth {
        code: Option<i64>,
        message: String,
        permanent: bool,
    },
    #[error("oa api error ({code:?}, HTTP {http_status}): {message}")]
    Api {
        code: Option<i64>,
        http_status: u16,
        message: String,
        retryable: bool,
    },
    #[error("transport error: {0}")]
    Transport(String),
    #[error("invalid payload: {0}")]
    Invalid(String),
}

impl OaApiError {
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::OAuth { permanent, .. } => !permanent,
            Self::Api { retryable, .. } => *retryable,
            Self::Transport(_) => true,
            Self::Invalid(_) => false,
        }
    }

    pub fn is_token_expired(&self) -> bool {
        matches!(
            self,
            Self::Api {
                code,
                http_status,
                ..
            } if *code == Some(-216) || *http_status == 401
        )
    }
}

pub struct OaTokenManager {
    creds: RwLock<OaStoredCredentials>,
    refresh_lock: Mutex<()>,
    persist: PersistCredentialsFn,
    oauth_url: String,
    http: reqwest::Client,
}

impl fmt::Debug for OaTokenManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut ds = f.debug_struct("OaTokenManager");
        ds.field("oauth_url", &self.oauth_url);
        if let Ok(guard) = self.creds.try_read() {
            let has_access_token = guard
                .access_token
                .as_deref()
                .map(|t| !t.trim().is_empty())
                .unwrap_or(false);
            ds.field("app_id", &guard.app_id)
                .field("has_access_token", &has_access_token)
                .field("expires_at_unix", &guard.expires_at_unix)
                .field("configured_at", &guard.configured_at)
                .field("app_secret", &"<redacted>")
                .field("oa_secret_key", &"<redacted>")
                .field("refresh_token", &"<redacted>");
        } else {
            ds.field("creds", &"<locked>");
        }
        ds.finish()
    }
}

impl OaTokenManager {
    pub fn new(
        initial: OaStoredCredentials,
        persist: PersistCredentialsFn,
        oauth_url: Option<String>,
    ) -> Result<Self, OaApiError> {
        let resolved_url = match oauth_url {
            Some(raw) if !raw.trim().is_empty() => {
                let trimmed = raw.trim();
                let parsed = url::Url::parse(trimmed)
                    .map_err(|e| OaApiError::Invalid(format!("invalid oauth_url: {e}")))?;
                if parsed.scheme() != "https" && parsed.scheme() != "http" {
                    return Err(OaApiError::Invalid(format!(
                        "unsupported oauth_url scheme: {}",
                        parsed.scheme()
                    )));
                }
                trimmed.to_string()
            }
            _ => DEFAULT_OAUTH_URL.to_string(),
        };

        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(HTTP_TIMEOUT_SECS))
            .build()
            .map_err(|e| OaApiError::Transport(format!("failed to build oauth http client: {e}")))?;

        Ok(Self {
            creds: RwLock::new(initial),
            refresh_lock: Mutex::new(()),
            persist,
            oauth_url: resolved_url,
            http,
        })
    }

    pub async fn valid_access_token(&self) -> Result<String, OaApiError> {
        {
            let guard = self.creds.read().await;
            if let Some(token) = fresh_access_token(&guard, now_unix_secs()) {
                return Ok(token);
            }
        }

        let _refresh_guard = self.refresh_lock.lock().await;
        {
            let guard = self.creds.read().await;
            if let Some(token) = fresh_access_token(&guard, now_unix_secs()) {
                return Ok(token);
            }
        }

        self.refresh_locked().await
    }

    pub async fn force_refresh(&self, failed_token: &str) -> Result<String, OaApiError> {
        let _refresh_guard = self.refresh_lock.lock().await;
        {
            let guard = self.creds.read().await;
            if let Some(token) = fresh_access_token(&guard, now_unix_secs()) {
                if token != failed_token {
                    return Ok(token);
                }
            }
        }

        self.refresh_locked().await
    }

    pub async fn credentials_snapshot(&self) -> OaStoredCredentials {
        self.creds.read().await.clone()
    }

    async fn refresh_locked(&self) -> Result<String, OaApiError> {
        let current = self.creds.read().await.clone();

        let refresh_token = current.refresh_token.trim();
        if refresh_token.is_empty() {
            return Err(OaApiError::OAuth {
                code: None,
                message: "missing refresh_token".to_string(),
                permanent: true,
            });
        }
        let app_id = current.app_id.trim();
        if app_id.is_empty() {
            return Err(OaApiError::OAuth {
                code: None,
                message: "missing app_id".to_string(),
                permanent: true,
            });
        }
        let app_secret = current.app_secret.trim();
        if app_secret.is_empty() {
            return Err(OaApiError::OAuth {
                code: None,
                message: "missing app_secret".to_string(),
                permanent: true,
            });
        }

        let secret_header = HeaderValue::from_str(app_secret).map_err(|_| OaApiError::OAuth {
            code: None,
            message: "invalid app_secret header value".to_string(),
            permanent: true,
        })?;

        let form_body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("refresh_token", refresh_token)
            .append_pair("app_id", app_id)
            .append_pair("grant_type", "refresh_token")
            .finish();

        let now_before = now_unix_secs();

        let response = self
            .http
            .post(&self.oauth_url)
            .header("secret_key", secret_header)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(form_body)
            .send()
            .await
            .map_err(|e| OaApiError::Transport(format!("oauth refresh request failed: {e}")))?;

        let status = response.status();
        let raw_body = response
            .text()
            .await
            .map_err(|e| OaApiError::Transport(format!("failed to read oauth response: {e}")))?;

        let payload: serde_json::Value = match serde_json::from_str(&raw_body) {
            Ok(v) => v,
            Err(parse_err) => {
                if !status.is_success() {
                    return Err(OaApiError::OAuth {
                        code: None,
                        message: format!(
                            "HTTP {}: {}",
                            status.as_u16(),
                            truncate_for_error(&raw_body, 256)
                        ),
                        permanent: false,
                    });
                }
                return Err(OaApiError::Invalid(format!(
                    "invalid oauth json response: {parse_err}"
                )));
            }
        };

        let error_code = payload.get("error").and_then(parse_i64_field);
        if matches!(error_code, Some(code) if code != 0) || !status.is_success() {
            let permanent = is_permanent_oauth_error(error_code);
            let message = extract_oauth_error_message(&payload)
                .unwrap_or_else(|| format!("oauth endpoint returned HTTP {}", status.as_u16()));
            tracing::warn!(
                app_id = %current.app_id,
                http_status = status.as_u16(),
                error_code = ?error_code,
                permanent,
                "zalo oa oauth token refresh rejected"
            );
            return Err(OaApiError::OAuth {
                code: error_code,
                message,
                permanent,
            });
        }

        let access_token = match payload
            .get("access_token")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(token) => token.to_string(),
            None => {
                let permanent = is_permanent_oauth_error(error_code);
                let message = extract_oauth_error_message(&payload)
                    .unwrap_or_else(|| "missing access_token in oauth response".to_string());
                tracing::warn!(
                    app_id = %current.app_id,
                    http_status = status.as_u16(),
                    error_code = ?error_code,
                    permanent,
                    "zalo oa oauth response missing access_token"
                );
                return Err(OaApiError::OAuth {
                    code: error_code,
                    message,
                    permanent,
                });
            }
        };

        let next_refresh_token = payload
            .get("refresh_token")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| current.refresh_token.clone());

        let expires_in = parse_expires_in(payload.get("expires_in"));
        let expires_at_unix = now_before.saturating_add(expires_in);

        let mut updated = current;
        updated.refresh_token = next_refresh_token;
        updated.access_token = Some(access_token.clone());
        updated.expires_at_unix = Some(expires_at_unix);

        if let Err(err) = (self.persist)(updated.clone()).await {
            tracing::error!(
                app_id = %updated.app_id,
                error = %err,
                "failed to persist refreshed zalo oa credentials"
            );
            return Err(OaApiError::Transport(format!(
                "failed to persist refreshed credentials: {err}"
            )));
        }

        {
            let mut guard = self.creds.write().await;
            *guard = updated;
        }

        tracing::info!(
            expires_in_secs = expires_in,
            "refreshed and persisted zalo oa access token"
        );

        Ok(access_token)
    }
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn fresh_access_token(creds: &OaStoredCredentials, now: i64) -> Option<String> {
    let token = creds.access_token.as_deref()?;
    if token.trim().is_empty() {
        return None;
    }
    let expires_at = creds.expires_at_unix?;
    if expires_at > now.saturating_add(REFRESH_EARLY_SECS) {
        Some(token.to_string())
    } else {
        None
    }
}

fn parse_i64_field(value: &serde_json::Value) -> Option<i64> {
    match value {
        serde_json::Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok())),
        serde_json::Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn parse_expires_in(value: Option<&serde_json::Value>) -> i64 {
    match value.and_then(parse_i64_field) {
        Some(secs) if secs > 0 => secs,
        _ => DEFAULT_EXPIRES_IN_SECS,
    }
}

fn is_permanent_oauth_error(code: Option<i64>) -> bool {
    matches!(code, Some(-14014 | -14019 | -14020 | -14004 | -14005))
}

fn extract_oauth_error_message(payload: &serde_json::Value) -> Option<String> {
    for key in ["error_description", "error_reason", "message", "error_name"] {
        if let Some(s) = payload.get(key).and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn truncate_for_error(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "<empty body>".to_string();
    }
    let mut chars = trimmed.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}...")
    } else {
        prefix
    }
}
