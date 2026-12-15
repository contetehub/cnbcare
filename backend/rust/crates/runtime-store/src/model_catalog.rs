//! Model catalog fetcher (`model_catalog.py` port): calls `GET /models` on the configured
//! OpenAI-compatible or Anthropic provider endpoint and returns sorted unique model IDs.

use std::collections::BTreeSet;
use std::time::Duration;

use agent_proto::{ModelError, ModelErrorKind, ModelSettings, Provider};
use serde::Deserialize;

pub const LIST_TIMEOUT_S: f64 = 15.0;
pub const NO_KEY: &str = "none";
pub const ANTHROPIC_PAGE: usize = 1000;
pub const ANTHROPIC_VERSION: &str = "2023-06-01";
pub const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
pub const DEFAULT_ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com";

#[derive(Debug, Deserialize)]
struct ModelsListResponse {
    #[serde(default)]
    data: Vec<ModelListItem>,
}

#[derive(Debug, Deserialize)]
struct ModelListItem {
    id: String,
}

/// Queries the provider's `GET /models` endpoint and returns sorted, deduplicated model IDs.
pub async fn list_models(settings: &ModelSettings) -> Result<Vec<String>, ModelError> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs_f64(LIST_TIMEOUT_S))
        .build()
        .map_err(|err| ModelError::new(ModelErrorKind::Transient, err.to_string()))?;

    let key = if settings.api_key.is_empty() {
        NO_KEY
    } else {
        settings.api_key.as_str()
    };

    let req = match settings.provider {
        Provider::Anthropic => {
            let base = settings
                .base_url
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(DEFAULT_ANTHROPIC_BASE_URL)
                .trim_end_matches('/');
            let url = if base.ends_with("/v1") {
                format!("{base}/models?limit={ANTHROPIC_PAGE}")
            } else {
                format!("{base}/v1/models?limit={ANTHROPIC_PAGE}")
            };
            client
                .get(&url)
                .header("x-api-key", key)
                .header("anthropic-version", ANTHROPIC_VERSION)
        }
        Provider::OpenaiCompatible => {
            let base = settings
                .base_url
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(DEFAULT_OPENAI_BASE_URL)
                .trim_end_matches('/');
            let url = format!("{base}/models");
            client.get(&url).bearer_auth(key)
        }
    };

    let response = req.send().await.map_err(|err| {
        if err.is_timeout() || err.is_connect() {
            ModelError::new(ModelErrorKind::Transient, err.to_string())
        } else {
            ModelError::new(ModelErrorKind::Unknown, err.to_string())
        }
    })?;

    let status = response.status();
    if !status.is_success() {
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<f64>().ok());
        let body = response.text().await.unwrap_or_default();
        let kind = classify_http_status(status.as_u16());
        let snippet: String = body.chars().take(300).collect();
        return Err(
            ModelError::new(kind, format!("HTTP {}: {snippet}", status.as_u16()))
                .with_retry_after(retry_after),
        );
    }

    let parsed: ModelsListResponse = response
        .json()
        .await
        .map_err(|err| ModelError::new(ModelErrorKind::Transient, err.to_string()))?;

    let ids: BTreeSet<String> = parsed
        .data
        .into_iter()
        .map(|item| item.id)
        .filter(|id| !id.is_empty())
        .collect();
    Ok(ids.into_iter().collect())
}

fn classify_http_status(code: u16) -> ModelErrorKind {
    match code {
        401 | 403 => ModelErrorKind::Auth,
        429 => ModelErrorKind::RateLimit,
        408 | 500..=599 => ModelErrorKind::Transient,
        400 | 404 => ModelErrorKind::Config,
        _ => ModelErrorKind::Unknown,
    }
}
