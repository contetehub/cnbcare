//! OpenAI-compatible HTTP embedding client (`POST …/embeddings`) with vector truncation,
//! L2 normalization, probe support, and human-readable Vietnamese error reporting.

use std::time::{Duration, Instant};

use reqwest::redirect::Policy;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::text::truncate_chars;

pub const EMBED_BATCH: usize = 16;
pub const EMBED_MAX_CHARS: usize = 8000;
pub const TEST_TEXT: &str = "Kiểm tra kết nối: ghi chú tổng hợp công việc tuần này";
pub const BODY_LOOKED_AT: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbeddingErrorKind {
    Config,
    Auth,
    NotFound,
    RateLimit,
    Server,
    Timeout,
    Network,
    BadResponse,
    Dimensions,
}

impl EmbeddingErrorKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Auth => "auth",
            Self::NotFound => "not_found",
            Self::RateLimit => "rate_limit",
            Self::Server => "server",
            Self::Timeout => "timeout",
            Self::Network => "network",
            Self::BadResponse => "bad_response",
            Self::Dimensions => "dimensions",
        }
    }

    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::RateLimit | Self::Server | Self::Timeout | Self::Network | Self::BadResponse
        )
    }
}

#[derive(Debug, Clone, Error)]
#[error("{message}")]
pub struct EmbeddingError {
    pub kind: EmbeddingErrorKind,
    pub message: String,
}

impl EmbeddingError {
    pub fn new(kind: EmbeddingErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn is_transient(&self) -> bool {
        self.kind.is_transient()
    }

    pub fn timeout(timeout_s: f64) -> Self {
        Self::new(
            EmbeddingErrorKind::Timeout,
            format!("Quá {} giây không trả lời.", format_seconds(timeout_s)),
        )
    }
}

#[derive(Debug, Clone)]
pub struct EmbeddingConfig {
    pub base_url: String,
    pub model: String,
    pub dimensions: usize,
    pub query_prefix: String,
    pub document_prefix: String,
    pub api_key: String,
    pub key_broken: bool,
}

impl EmbeddingConfig {
    pub fn ready(&self) -> bool {
        !self.base_url.trim().is_empty()
            && !self.model.trim().is_empty()
            && !self.api_key.is_empty()
            && !self.key_broken
    }

    /// 16-hex identifier of `(model, dimensions, document_prefix)`.
    pub fn space(&self) -> String {
        let raw = format!("{}|{}|{}", self.model, self.dimensions, self.document_prefix);
        let mut hasher = Sha256::new();
        hasher.update(raw.as_bytes());
        hex::encode(hasher.finalize())[..16].to_string()
    }

    pub fn endpoint(&self) -> String {
        let base = self.base_url.trim().trim_end_matches('/');
        if base.ends_with("/embeddings") {
            base.to_string()
        } else {
            format!("{base}/embeddings")
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Probe {
    pub dimensions: usize,
    pub norm: f64,
    pub ms: f64,
}

#[derive(Debug, Clone)]
pub struct EmbeddingClient {
    http: reqwest::Client,
}

impl Default for EmbeddingClient {
    fn default() -> Self {
        Self::new()
    }
}

impl EmbeddingClient {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .redirect(Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { http }
    }

    /// Returns one L2-normalised vector of `config.dimensions` per input text, in order.
    pub async fn embed(
        &self,
        config: &EmbeddingConfig,
        texts: &[String],
        timeout_s: f64,
    ) -> Result<Vec<Vec<f32>>, EmbeddingError> {
        let raw_vectors = self.call(config, texts, timeout_s).await?;
        let mut out = Vec::with_capacity(raw_vectors.len());
        for raw in raw_vectors {
            let cut = cut_vector(&raw, config.dimensions)?;
            out.push(normalise_vector(cut)?);
        }
        Ok(out)
    }

    /// Single tiny probe call to verify embedding settings, returning raw dimensions, L2 norm, and latency.
    pub async fn probe(
        &self,
        config: &EmbeddingConfig,
        timeout_s: f64,
    ) -> Result<Probe, EmbeddingError> {
        let started = Instant::now();
        let input = vec![TEST_TEXT.to_string()];
        let mut raw_vectors = self.call(config, &input, timeout_s).await?;
        let raw = raw_vectors
            .pop()
            .ok_or_else(unreadable_error)?;
        if raw.len() < config.dimensions {
            return Err(short_error(config.dimensions, raw.len()));
        }
        let norm = raw.iter().map(|&x| x * x).sum::<f64>().sqrt();
        Ok(Probe {
            dimensions: raw.len(),
            norm,
            ms: started.elapsed().as_secs_f64() * 1000.0,
        })
    }

    async fn call(
        &self,
        config: &EmbeddingConfig,
        texts: &[String],
        timeout_s: f64,
    ) -> Result<Vec<Vec<f64>>, EmbeddingError> {
        if !config.ready() {
            return Err(not_ready_error(config));
        }
        if texts.is_empty() || texts.len() > EMBED_BATCH {
            return Err(EmbeddingError::new(
                EmbeddingErrorKind::Config,
                format!("1 to {EMBED_BATCH} texts per call, got {}", texts.len()),
            ));
        }

        let input: Vec<&str> = texts
            .iter()
            .map(|t| truncate_chars(t, EMBED_MAX_CHARS))
            .collect();
        let body = json!({
            "model": config.model,
            "input": input,
            "dimensions": config.dimensions,
            "encoding_format": "float",
        });

        let endpoint = config.endpoint();
        let timeout = Duration::from_secs_f64(timeout_s.max(0.1));

        let response = self
            .http
            .post(&endpoint)
            .bearer_auth(&config.api_key)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .timeout(timeout)
            .json(&body)
            .send()
            .await
            .map_err(|err| {
                if err.is_timeout() {
                    EmbeddingError::timeout(timeout_s)
                } else {
                    let host = reqwest::Url::parse(&endpoint)
                        .ok()
                        .and_then(|u| u.host_str().map(str::to_string))
                        .unwrap_or_else(|| "dịch vụ embedding".to_string());
                    EmbeddingError::new(
                        EmbeddingErrorKind::Network,
                        format!("Không kết nối được tới {host}."),
                    )
                }
            })?;

        let status = response.status().as_u16();
        if status >= 400 {
            let err_body = response.text().await.unwrap_or_default();
            return Err(http_error(status, &err_body, config.dimensions));
        }

        let payload: EmbeddingResponse = response.json().await.map_err(|_| unreadable_error())?;
        parse_vectors(payload, texts.len())
    }
}

#[derive(Debug, Deserialize)]
struct EmbeddingResponse {
    data: Vec<EmbeddingRow>,
}

#[derive(Debug, Deserialize)]
struct EmbeddingRow {
    index: usize,
    embedding: Vec<f64>,
}

fn not_ready_error(config: &EmbeddingConfig) -> EmbeddingError {
    if config.key_broken {
        EmbeddingError::new(
            EmbeddingErrorKind::Config,
            "Khóa API đã lưu không giải mã được (khóa bí mật của agent đã đổi). Nhập lại khóa.",
        )
    } else {
        EmbeddingError::new(
            EmbeddingErrorKind::Config,
            "Chưa cài địa chỉ, model hoặc khóa API cho embedding.",
        )
    }
}

fn short_error(wanted: usize, got: usize) -> EmbeddingError {
    EmbeddingError::new(
        EmbeddingErrorKind::Dimensions,
        format!("Dịch vụ trả về {got} chiều, ít hơn số chiều đã cài ({wanted})."),
    )
}

fn unreadable_error() -> EmbeddingError {
    EmbeddingError::new(
        EmbeddingErrorKind::BadResponse,
        "Dịch vụ trả về dữ liệu không đọc được.",
    )
}

fn http_error(code: u16, body: &str, dimensions: usize) -> EmbeddingError {
    if code == 401 || code == 403 {
        return EmbeddingError::new(EmbeddingErrorKind::Auth, "Khóa API sai hoặc hết hạn.");
    }
    if code == 404 {
        return EmbeddingError::new(
            EmbeddingErrorKind::NotFound,
            "Sai địa chỉ hoặc tên model.",
        );
    }
    if code == 429 {
        return EmbeddingError::new(
            EmbeddingErrorKind::RateLimit,
            "Dịch vụ embedding đang giới hạn lượt gọi, thử lại sau.",
        );
    }
    if code >= 500 {
        return EmbeddingError::new(
            EmbeddingErrorKind::Server,
            format!("Dịch vụ embedding lỗi (HTTP {code})."),
        );
    }
    if truncate_chars(body, BODY_LOOKED_AT)
        .to_lowercase()
        .contains("dimension")
    {
        return EmbeddingError::new(
            EmbeddingErrorKind::Dimensions,
            format!("Model không nhận số chiều {dimensions}."),
        );
    }
    EmbeddingError::new(
        EmbeddingErrorKind::BadResponse,
        format!("Dịch vụ từ chối yêu cầu (HTTP {code})."),
    )
}

fn parse_vectors(
    mut payload: EmbeddingResponse,
    expected_count: usize,
) -> Result<Vec<Vec<f64>>, EmbeddingError> {
    payload.data.sort_by_key(|row| row.index);
    if payload.data.len() != expected_count {
        return Err(unreadable_error());
    }
    let mut out = Vec::with_capacity(expected_count);
    for row in payload.data {
        if row.embedding.iter().any(|x| !x.is_finite()) {
            return Err(unreadable_error());
        }
        out.push(row.embedding);
    }
    Ok(out)
}

fn cut_vector(vector: &[f64], dimensions: usize) -> Result<&[f64], EmbeddingError> {
    if vector.len() < dimensions {
        return Err(short_error(dimensions, vector.len()));
    }
    Ok(&vector[..dimensions])
}

fn normalise_vector(vector: &[f64]) -> Result<Vec<f32>, EmbeddingError> {
    let norm = vector.iter().map(|&x| x * x).sum::<f64>().sqrt();
    if !norm.is_finite() || norm == 0.0 {
        return Err(unreadable_error());
    }
    Ok(vector.iter().map(|&x| (x / norm) as f32).collect())
}

pub fn format_seconds(seconds: f64) -> String {
    if (seconds - seconds.round()).abs() < 1e-9 {
        format!("{}", seconds.round() as i64)
    } else {
        format!("{seconds}")
    }
}
