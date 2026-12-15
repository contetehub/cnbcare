//! Background chunk embedder, LRU query vector cache, and `agent_proto::EmbeddingService`
//! implementation registered on `ctx.services`.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agent_proto::{EmbeddingService, EmbeddingUnavailableError, PluginJobRunner};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::Serialize;
use tokio::sync::Notify;

use crate::embedding::{EmbeddingClient, EmbeddingConfig, EmbeddingError, EMBED_BATCH};
use crate::store::PostgresKnowledgeStore;

pub const IDLE_S: f64 = 5.0;
pub const NOT_READY_S: f64 = 30.0;
pub const BACKOFF_S: &[f64] = &[5.0, 15.0, 60.0, 300.0];
pub const STOP_S: f64 = 300.0;
pub const CLEANUP_EVERY_S: f64 = 3600.0;
pub const QUERY_CACHE: usize = 512;
pub const DOCUMENT_TIMEOUT_S: f64 = 60.0;

pub const NOT_CONNECTED: &str = "Embedding chưa kết nối: đang tìm bằng từ khóa.";
pub const KEY_BROKEN: &str =
    "Khóa API đã lưu không giải mã được. Nhập lại khóa: đang tìm bằng từ khóa.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EmbedState {
    Off,
    Working,
    Ok,
    Error,
}

#[derive(Debug, Clone, Serialize)]
pub struct EmbedStatus {
    pub state: EmbedState,
    pub message: Option<String>,
    pub missing: i64,
    pub model: Option<String>,
    pub last_ok_at: Option<DateTime<Utc>>,
}

#[async_trait]
pub trait EmbeddingConfigProvider: Send + Sync {
    async fn embedding_config(&self) -> anyhow::Result<EmbeddingConfig>;
}

enum StepError {
    Embedding(EmbeddingError),
    Other(anyhow::Error),
}

struct EmbedderInner {
    error: Option<String>,
    last_ok: Option<DateTime<Utc>>,
    cache: VecDeque<((String, String, String), Vec<f32>)>,
}

pub struct Embedder {
    store: Arc<PostgresKnowledgeStore>,
    client: Arc<EmbeddingClient>,
    config_provider: Arc<dyn EmbeddingConfigProvider>,
    idle_s: f64,
    wake: Notify,
    inner: Mutex<EmbedderInner>,
}

impl Embedder {
    pub fn new(
        store: Arc<PostgresKnowledgeStore>,
        client: Arc<EmbeddingClient>,
        config_provider: Arc<dyn EmbeddingConfigProvider>,
        idle_s: f64,
    ) -> Self {
        Self {
            store,
            client,
            config_provider,
            idle_s,
            wake: Notify::new(),
            inner: Mutex::new(EmbedderInner {
                error: None,
                last_ok: None,
                cache: VecDeque::with_capacity(QUERY_CACHE),
            }),
        }
    }

    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Embeds one batch of chunks missing a vector in the active space.
    /// Returns `Ok(true)` when at least one batch was embedded.
    pub async fn step(&self) -> Result<bool, anyhow::Error> {
        match self.step_inner().await {
            Ok(worked) => Ok(worked),
            Err(StepError::Embedding(err)) => Err(err.into()),
            Err(StepError::Other(err)) => Err(err),
        }
    }

    async fn step_inner(&self) -> Result<bool, StepError> {
        let config = self
            .config_provider
            .embedding_config()
            .await
            .map_err(StepError::Other)?;
        if !config.ready() {
            return Ok(false);
        }
        let space = config.space();
        let items = self
            .store
            .missing_vectors(&space, EMBED_BATCH as i64)
            .await
            .map_err(StepError::Other)?;
        if items.is_empty() {
            self.mark_succeeded();
            return Ok(false);
        }

        let texts: Vec<String> = items
            .iter()
            .map(|(_, text)| format!("{}{}", config.document_prefix, text))
            .collect();
        let started = Instant::now();
        let vectors = match self.client.embed(&config, &texts, DOCUMENT_TIMEOUT_S).await {
            Ok(vecs) => vecs,
            Err(err) if err.is_transient() => self
                .client
                .embed(&config, &texts, DOCUMENT_TIMEOUT_S)
                .await
                .map_err(StepError::Embedding)?,
            Err(err) => return Err(StepError::Embedding(err)),
        };

        let pairs: Vec<(String, Vec<f32>)> = items
            .iter()
            .zip(vectors.into_iter())
            .map(|((hash, _), vec)| (hash.clone(), vec))
            .collect();
        self.store
            .save_vectors(&space, &pairs)
            .await
            .map_err(StepError::Other)?;
        self.mark_succeeded();
        tracing::info!(
            "embedded {} texts in {:.0} ms",
            items.len(),
            started.elapsed().as_secs_f64() * 1000.0
        );
        Ok(true)
    }

    /// Long-running background job: embeds missing chunks in batches, cleans stale vectors hourly,
    /// and backs off on errors without crashing.
    pub async fn run(&self) {
        let mut failures: usize = 0;
        let mut last_space: Option<String> = None;
        let mut cleaned = Instant::now();

        loop {
            match self.config_provider.embedding_config().await {
                Ok(config) => {
                    let space = config.space();
                    if last_space.as_deref() != Some(space.as_str()) {
                        last_space = Some(space.clone());
                        failures = 0;
                    }
                    match self.step_inner().await {
                        Ok(worked) => {
                            failures = 0;
                            if config.ready()
                                && cleaned.elapsed().as_secs_f64() >= CLEANUP_EVERY_S
                            {
                                cleaned = Instant::now();
                                if let Err(err) = self.store.drop_stale_vectors(&space).await {
                                    tracing::warn!("drop_stale_vectors failed: {err}");
                                }
                            }
                            if worked {
                                tokio::task::yield_now().await;
                                continue;
                            }
                            self.wait_for(if config.ready() {
                                self.idle_s
                            } else {
                                NOT_READY_S
                            })
                            .await;
                        }
                        Err(StepError::Embedding(err)) => {
                            self.set_error(err.message.clone());
                            tracing::warn!("embedding failed ({})", err.kind.as_str());
                            let wait = if err.is_transient() {
                                BACKOFF_S[failures.min(BACKOFF_S.len() - 1)]
                            } else {
                                STOP_S
                            };
                            failures = failures.saturating_add(1);
                            self.wait_for(wait).await;
                        }
                        Err(StepError::Other(err)) => {
                            self.set_error("Lỗi khi nhúng, xem log agent.".to_string());
                            tracing::error!("embedding job failed: {err:#}");
                            let wait = BACKOFF_S[failures.min(BACKOFF_S.len() - 1)];
                            failures = failures.saturating_add(1);
                            self.wait_for(wait).await;
                        }
                    }
                }
                Err(err) => {
                    self.set_error("Lỗi khi nhúng, xem log agent.".to_string());
                    tracing::error!("embedding config load failed: {err:#}");
                    let wait = BACKOFF_S[failures.min(BACKOFF_S.len() - 1)];
                    failures = failures.saturating_add(1);
                    self.wait_for(wait).await;
                }
            }
        }
    }

    /// Embeds a question for search using an in-memory LRU cache (`QUERY_CACHE = 512`).
    /// No retries so searches remain responsive.
    pub async fn query_vector(
        &self,
        question: &str,
        timeout_s: f64,
    ) -> Result<(Vec<f32>, String), EmbeddingError> {
        let config = self
            .config_provider
            .embedding_config()
            .await
            .map_err(|err| {
                EmbeddingError::new(
                    crate::embedding::EmbeddingErrorKind::Config,
                    format!("Không đọc được cấu hình embedding: {err}"),
                )
            })?;
        let space = config.space();
        let trimmed = question.trim().to_string();
        let key = (space.clone(), config.query_prefix.clone(), trimmed.clone());

        if let Some(cached) = self.cache_get(&key) {
            return Ok((cached, space));
        }

        let input = vec![format!("{}{}", config.query_prefix, trimmed)];
        let timeout = Duration::from_secs_f64(timeout_s.max(0.1));
        let mut vectors = tokio::time::timeout(timeout, self.client.embed(&config, &input, timeout_s))
            .await
            .map_err(|_| EmbeddingError::timeout(timeout_s))??;
        let vector = vectors.pop().ok_or_else(|| {
            EmbeddingError::new(
                crate::embedding::EmbeddingErrorKind::BadResponse,
                "Dịch vụ trả về dữ liệu không đọc được.",
            )
        })?;

        self.cache_put(key, vector.clone());
        Ok((vector, space))
    }

    pub async fn status(&self) -> anyhow::Result<EmbedStatus> {
        let config = self.config_provider.embedding_config().await?;
        if !config.ready() {
            return Ok(EmbedStatus {
                state: EmbedState::Off,
                message: Some(if config.key_broken {
                    KEY_BROKEN.to_string()
                } else {
                    NOT_CONNECTED.to_string()
                }),
                missing: 0,
                model: None,
                last_ok_at: None,
            });
        }

        let missing = self.store.missing_count(&config.space()).await?;
        let (error, last_ok) = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            (guard.error.clone(), guard.last_ok)
        };

        if let Some(msg) = error {
            return Ok(EmbedStatus {
                state: EmbedState::Error,
                message: Some(msg),
                missing,
                model: Some(config.model),
                last_ok_at: last_ok,
            });
        }

        Ok(EmbedStatus {
            state: if missing > 0 {
                EmbedState::Working
            } else {
                EmbedState::Ok
            },
            message: None,
            missing,
            model: Some(config.model),
            last_ok_at: last_ok,
        })
    }

    fn mark_succeeded(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.error = None;
        guard.last_ok = Some(Utc::now());
    }

    fn set_error(&self, message: String) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.error = Some(message);
    }

    fn cache_get(&self, key: &(String, String, String)) -> Option<Vec<f32>> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let pos = guard.cache.iter().position(|(k, _)| k == key)?;
        let entry = guard.cache.remove(pos)?;
        let vector = entry.1.clone();
        guard.cache.push_back(entry);
        Some(vector)
    }

    fn cache_put(&self, key: (String, String, String), vector: Vec<f32>) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = guard.cache.iter().position(|(k, _)| k == &key) {
            guard.cache.remove(pos);
        }
        guard.cache.push_back((key, vector));
        while guard.cache.len() > QUERY_CACHE {
            guard.cache.pop_front();
        }
    }

    async fn wait_for(&self, seconds: f64) {
        let duration = Duration::from_secs_f64(seconds.max(0.1));
        tokio::select! {
            _ = self.wake.notified() => {}
            _ = tokio::time::sleep(duration) => {}
        }
    }
}

/// Background job adapter for `PluginBundle::background_jobs`.
pub struct EmbedJobRunner {
    embedder: Arc<Embedder>,
}

impl EmbedJobRunner {
    pub fn new(embedder: Arc<Embedder>) -> Self {
        Self { embedder }
    }
}

#[async_trait]
impl PluginJobRunner for EmbedJobRunner {
    async fn run(&self) {
        self.embedder.run().await;
    }
}

/// Cross-plugin `EmbeddingService` implementation provided via `ctx.services.provide_embeddings`.
pub struct SharedEmbeddings {
    config_provider: Arc<dyn EmbeddingConfigProvider>,
    client: Arc<EmbeddingClient>,
    embedder: Arc<Embedder>,
}

impl SharedEmbeddings {
    pub fn new(
        config_provider: Arc<dyn EmbeddingConfigProvider>,
        client: Arc<EmbeddingClient>,
        embedder: Arc<Embedder>,
    ) -> Self {
        Self {
            config_provider,
            client,
            embedder,
        }
    }
}

#[async_trait]
impl EmbeddingService for SharedEmbeddings {
    async fn space(&self) -> Option<String> {
        let config = self.config_provider.embedding_config().await.ok()?;
        if config.ready() {
            Some(config.space())
        } else {
            None
        }
    }

    async fn embed_documents(
        &self,
        texts: &[String],
        timeout_s: f64,
    ) -> Result<(Vec<Vec<f32>>, String), EmbeddingUnavailableError> {
        let config = self
            .config_provider
            .embedding_config()
            .await
            .map_err(|err| EmbeddingUnavailableError(err.to_string()))?;
        if !config.ready() {
            return Err(EmbeddingUnavailableError(
                "Embedding chưa kết nối.".to_string(),
            ));
        }

        let mut vectors = Vec::with_capacity(texts.len());
        for batch in texts.chunks(EMBED_BATCH) {
            let prefixed: Vec<String> = batch
                .iter()
                .map(|t| format!("{}{}", config.document_prefix, t))
                .collect();
            let batch_vecs = self
                .client
                .embed(&config, &prefixed, timeout_s)
                .await
                .map_err(|err| EmbeddingUnavailableError(err.message))?;
            vectors.extend(batch_vecs);
        }
        Ok((vectors, config.space()))
    }

    async fn embed_query(
        &self,
        text: &str,
        timeout_s: f64,
    ) -> Result<(Vec<f32>, String), EmbeddingUnavailableError> {
        self.embedder
            .query_vector(text, timeout_s)
            .await
            .map_err(|err| EmbeddingUnavailableError(err.message))
    }
}
