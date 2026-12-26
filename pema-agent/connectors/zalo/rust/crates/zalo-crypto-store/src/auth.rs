use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hmac::{Hmac, Mac};
use http::header::{HeaderValue, AUTHORIZATION};
use http::HeaderMap;
use sha2::{Digest, Sha256};

type HmacSha256 = Hmac<Sha256>;

pub const CONNECTOR_HEADER: &str = "x-connector";
pub const TIMESTAMP_HEADER: &str = "x-timestamp";
pub const SIGNATURE_HEADER: &str = "x-signature";
pub const TOLERANCE_S: i64 = 300;
pub const FETCH_TIMEOUT_S: u64 = 5;

const DEFAULT_CACHE_TTL_S: u64 = 30;
const MAX_CACHE_ENTRIES: usize = 500;

fn compute_mac(key: &str, timestamp: &str, method: &str, path: &str, body: &[u8]) -> HmacSha256 {
    let mut mac =
        HmacSha256::new_from_slice(key.as_bytes()).expect("HMAC-SHA256 accepts any key length");
    let prefix = format!("{timestamp}\n{}\n{path}\n", method.to_ascii_uppercase());
    mac.update(prefix.as_bytes());
    mac.update(body);
    mac
}

pub fn sign_connector(
    key: &str,
    connector: &str,
    method: &str,
    path: &str,
    body: &[u8],
    now_s: i64,
) -> Vec<(String, String)> {
    let timestamp = now_s.to_string();
    let mac = compute_mac(key, &timestamp, method, path, body);
    let signature = hex::encode(mac.finalize().into_bytes());
    vec![
        ("X-Connector".to_string(), connector.to_string()),
        ("X-Timestamp".to_string(), timestamp),
        ("X-Signature".to_string(), signature),
    ]
}

pub fn verify_connector(
    key: &str,
    connector: &str,
    headers: &HeaderMap,
    method: &str,
    path: &str,
    body: &[u8],
    now_s: i64,
) -> bool {
    if key.is_empty() {
        return false;
    }

    let name = match headers.get(CONNECTOR_HEADER).and_then(|v| v.to_str().ok()) {
        Some(v) if !v.is_empty() => v,
        _ => return false,
    };
    let timestamp = match headers.get(TIMESTAMP_HEADER).and_then(|v| v.to_str().ok()) {
        Some(v) if !v.is_empty() => v,
        _ => return false,
    };
    let signature = match headers.get(SIGNATURE_HEADER).and_then(|v| v.to_str().ok()) {
        Some(v) if !v.is_empty() => v,
        _ => return false,
    };

    if name != connector {
        return false;
    }

    let ts = match timestamp.trim().parse::<i64>() {
        Ok(v) => v,
        Err(_) => return false,
    };
    if now_s.abs_diff(ts) > TOLERANCE_S as u64 {
        return false;
    }

    let sig_bytes = match hex::decode(signature.trim()) {
        Ok(bytes) => bytes,
        Err(_) => return false,
    };

    let mac = compute_mac(key, timestamp, method, path, body);
    mac.verify_slice(&sig_bytes).is_ok()
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct AgentUnavailableError(pub String);

#[derive(Clone)]
pub struct AgentLogins {
    url: String,
    keep: Duration,
    client: reqwest::Client,
    good: Arc<Mutex<HashMap<String, (String, Instant)>>>,
}

impl AgentLogins {
    pub fn new(agent_url: &str) -> Self {
        Self::with_ttl(agent_url, Duration::from_secs(DEFAULT_CACHE_TTL_S))
    }

    pub fn with_ttl(agent_url: &str, keep: Duration) -> Self {
        let url = format!("{}/v1/plugins/web/me", agent_url.trim_end_matches('/'));
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(FETCH_TIMEOUT_S))
            .build()
            .expect("failed to build internal reqwest client");
        Self {
            url,
            keep,
            client,
            good: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub async fn check(&self, token: &str) -> Result<Option<(String, bool)>, AgentUnavailableError> {
        let digest = hex::encode(Sha256::digest(token.as_bytes()));
        {
            let cache = self.good.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((email, cached_at)) = cache.get(&digest) {
                if cached_at.elapsed() < self.keep {
                    return Ok(Some((email.clone(), true)));
                }
            }
        }

        let auth_header = match HeaderValue::from_str(&format!("Bearer {token}")) {
            Ok(v) => v,
            Err(_) => return Ok(None),
        };

        let response = self
            .client
            .get(&self.url)
            .header(AUTHORIZATION, auth_header)
            .send()
            .await
            .map_err(|err| {
                AgentUnavailableError(format!("the agent at {} cannot be reached: {err}", self.url))
            })?;

        let status = response.status().as_u16();
        if matches!(status, 401 | 403 | 404) {
            let mut cache = self.good.lock().unwrap_or_else(|e| e.into_inner());
            cache.remove(&digest);
            return Ok(None);
        }
        if status != 200 {
            return Err(AgentUnavailableError(format!(
                "the agent at {} answered {}",
                self.url, status
            )));
        }

        let body: serde_json::Value = response.json().await.map_err(|err| {
            AgentUnavailableError(format!(
                "the agent at {} returned invalid JSON: {err}",
                self.url
            ))
        })?;
        let email = match body
            .as_object()
            .and_then(|obj| obj.get("email"))
            .and_then(|v| v.as_str())
        {
            Some(email) if !email.is_empty() => email.to_string(),
            _ => return Ok(None),
        };

        {
            let mut cache = self.good.lock().unwrap_or_else(|e| e.into_inner());
            if cache.len() >= MAX_CACHE_ENTRIES {
                cache.clear();
            }
            cache.insert(digest, (email.clone(), Instant::now()));
        }

        Ok(Some((email, true)))
    }
}
