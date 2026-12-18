//! Scenarios: episodes cut from the kept conversations, and the agent's use of them:
//! - `cut_once` / `keep_cutting`: cuts quiet conversations into redacted episodes.
//! - `embed_once` / `keep_embedding`: generates pgvector embeddings via `ServiceHub::embeddings()`
//!   and merges near-duplicate episodes (`MERGE_SIMILARITY = 0.93`).
//! - `search`: semantic vector search with automatic keyword (`tsvector` + term overlap) fallback.
//! - `ScenarioSearchTool` (`scenario_search` `ToolHandler`) and `ScenarioExamplesHook` (`PreModelHook`).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use agent_proto::{
    Block, ChannelHost, EmbeddingUnavailableError, HookContext, LlmRequest, Message,
    PluginJobRunner, PreModelHook, Role, ServiceHub, ToolContext, ToolHandler, ToolNetwork,
    ToolOutput, ToolSpecMeta,
};
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use serde_json::{json, Value};
use tokio::sync::Notify;
use tracing::warn;

use crate::episode_store::EpisodeStore;
use crate::episodes::{cut, GAP_S};
use crate::plugin::SettingsManager;
use crate::scenario_models::{Counts, Hit, Reach, Scope};
use crate::settings::ScenarioSettings;
use crate::store::ConversationStore;
use crate::words::query_terms;

pub const CUT_EVERY_S: f64 = 120.0;
pub const EMBED_IDLE_S: f64 = 10.0;
pub const EMBED_BATCH: i64 = 16;
pub const EMBED_TIMEOUT_S: f64 = 60.0;
pub const QUERY_TIMEOUT_S: f64 = 2.5;
pub const CUT_CONVERSATIONS: i64 = 20;
pub const CUT_MESSAGES: i64 = 5000;
/// Two questions this alike (by meaning) are one scenario that was asked twice.
pub const MERGE_SIMILARITY: f64 = 0.93;
pub const MIN_QUESTION_CHARS: usize = 6;
pub const SHOWN_CHARS: usize = 3200;
pub const LINE_CHARS: usize = 600;
pub const REPEAT_BONUS: f64 = 0.02;
pub const CACHE_CAP: usize = 128;
pub const BACKOFF_S: [f64; 4] = [10.0, 30.0, 120.0, 300.0];

pub const HEAD: &str = "## Tình huống tương tự đã xử lý trước đây\n\
Đây là vài đoạn hội thoại thực tế trước đây (đã che thông tin cá nhân) có ngữ cảnh gần giống. Tham khảo \
cách xử lý, giọng điệu và các bước phản hồi phù hợp. KHÔNG chép máy móc số liệu cũ đã lỗi thời; ưu tiên \
dữ liệu mới từ công cụ hoặc kho tri thức (`kb_search`). Không nhắc tới các đoạn hội thoại mẫu này khi trả lời.";

#[derive(Debug, Clone, Copy, Default)]
pub struct CutResult {
    pub conversations: usize,
    pub episodes: usize,
    pub joined: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum EmbedError {
    #[error("{0}")]
    Unavailable(#[from] EmbeddingUnavailableError),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

struct ExampleCache {
    order: VecDeque<(String, String)>,
    map: HashMap<(String, String), Option<String>>,
}

impl ExampleCache {
    fn new() -> Self {
        Self {
            order: VecDeque::with_capacity(CACHE_CAP + 1),
            map: HashMap::with_capacity(CACHE_CAP + 1),
        }
    }

    fn get(&self, key: &(String, String)) -> Option<Option<String>> {
        self.map.get(key).cloned()
    }

    fn insert(&mut self, key: (String, String), value: Option<String>) {
        if !self.map.contains_key(&key) {
            self.order.push_back(key.clone());
        }
        self.map.insert(key, value);
        while self.map.len() > CACHE_CAP {
            if let Some(oldest) = self.order.pop_front() {
                self.map.remove(&oldest);
            } else {
                break;
            }
        }
    }
}

pub struct Scenarios {
    conversations: Arc<dyn ConversationStore>,
    pub episodes: Arc<dyn EpisodeStore>,
    settings_mgr: Arc<SettingsManager>,
    services: Arc<ServiceHub>,
    channels: Arc<dyn ChannelHost>,
    embedding_error: RwLock<Option<String>>,
    cache: Mutex<ExampleCache>,
    wake: Notify,
}

impl Scenarios {
    pub fn new(
        conversations: Arc<dyn ConversationStore>,
        episodes: Arc<dyn EpisodeStore>,
        settings_mgr: Arc<SettingsManager>,
        services: Arc<ServiceHub>,
        channels: Arc<dyn ChannelHost>,
    ) -> Self {
        Self {
            conversations,
            episodes,
            settings_mgr,
            services,
            channels,
            embedding_error: RwLock::new(None),
            cache: Mutex::new(ExampleCache::new()),
            wake: Notify::new(),
        }
    }

    pub fn embedding_error(&self) -> Option<String> {
        self.embedding_error
            .read()
            .ok()
            .and_then(|g| g.clone())
    }

    fn set_embedding_error(&self, err: Option<String>) {
        if let Ok(mut g) = self.embedding_error.write() {
            *g = err;
        }
    }

    // --- making scenarios ---

    /// Cuts episodes from conversations quiet for `idle_s` seconds (default `GAP_S`).
    pub async fn cut_once(&self, idle_s: Option<f64>) -> anyhow::Result<CutResult> {
        let quiet = idle_s.unwrap_or(GAP_S);
        let idle_ms = (quiet * 1000.0).round() as i64;
        let idle_before = Utc::now() - ChronoDuration::milliseconds(idle_ms);
        let waiting = self
            .conversations
            .to_cut(idle_before, CUT_CONVERSATIONS)
            .await?;
        if waiting.is_empty() {
            return Ok(CutResult::default());
        }

        let conv_ids: Vec<String> = waiting.iter().map(|c| c.id.clone()).collect();
        let found = self
            .conversations
            .uncut_messages(&conv_ids, CUT_MESSAGES)
            .await?;

        let mut made = 0usize;
        let mut joined = 0usize;
        for conv in &waiting {
            let plugin = self.channels.channel_plugin(&conv.channel).unwrap_or_default();
            if let Some(msgs) = found.get(&conv.id) {
                for draft in cut(msgs, GAP_S) {
                    let (_, created) = self
                        .episodes
                        .add(&draft, &conv.channel, &plugin, &conv.id)
                        .await?;
                    if created {
                        made += 1;
                    } else {
                        joined += 1;
                    }
                }
            }
        }

        let mut marks: HashMap<String, i64> = HashMap::new();
        for (cid, rows) in &found {
            if let Some(max_seq) = rows.iter().map(|m| m.seq).max() {
                marks.insert(cid.clone(), max_seq);
            }
        }
        self.conversations.mark_cut(&marks).await?;

        if made > 0 {
            self.wake.notify_one();
        }

        Ok(CutResult {
            conversations: waiting.len(),
            episodes: made,
            joined,
        })
    }

    /// Generates vectors for one batch of episodes missing embeddings and merges near-duplicates.
    pub async fn embed_once(&self) -> Result<usize, EmbedError> {
        let Some(service) = self.services.embeddings() else {
            return Ok(0);
        };
        let Some(space) = service.space().await else {
            return Ok(0);
        };
        let missing = self.episodes.missing_vectors(&space, EMBED_BATCH).await?;
        if missing.is_empty() {
            self.set_embedding_error(None);
            return Ok(0);
        }

        let texts: Vec<String> = missing.iter().map(|(_, ask)| ask.clone()).collect();
        let (vectors, made_in) = service.embed_documents(&texts, EMBED_TIMEOUT_S).await?;
        if vectors.len() != missing.len() {
            return Err(EmbedError::Other(anyhow::anyhow!(
                "embedding count mismatch: expected {}, got {}",
                missing.len(),
                vectors.len()
            )));
        }

        let items: Vec<(String, Vec<f32>)> = missing
            .iter()
            .zip(vectors.into_iter())
            .map(|((id, _), vec)| (id.clone(), vec))
            .collect();
        self.episodes.save_vectors(&made_in, &items).await?;

        for (episode_id, _) in &missing {
            let _ = self
                .episodes
                .merge_into_nearest(episode_id, &made_in, MERGE_SIMILARITY)
                .await?;
        }

        self.set_embedding_error(None);
        Ok(missing.len())
    }

    /// Background job: periodically cuts quiet conversations into episodes.
    pub async fn keep_cutting(&self) {
        let interval = Duration::from_secs_f64(CUT_EVERY_S);
        loop {
            if let Err(err) = self.cut_once(None).await {
                warn!("scenarios not cut: {err}");
            }
            tokio::time::sleep(interval).await;
        }
    }

    /// Background job: embeds newly cut episodes with exponential backoff on unavailable service.
    pub async fn keep_embedding(&self) {
        let mut failures: usize = 0;
        loop {
            match self.embed_once().await {
                Ok(worked) => {
                    failures = 0;
                    if worked == 0 {
                        self.sleep_or_wake(EMBED_IDLE_S).await;
                    }
                }
                Err(EmbedError::Unavailable(err)) => {
                    self.set_embedding_error(Some(err.0));
                    let wait = BACKOFF_S[failures.min(BACKOFF_S.len() - 1)];
                    failures = failures.saturating_add(1);
                    self.sleep_or_wake(wait).await;
                }
                Err(EmbedError::Other(err)) => {
                    warn!("scenarios not embedded: {err}");
                    self.sleep_or_wake(BACKOFF_S[0]).await;
                }
            }
        }
    }

    async fn sleep_or_wake(&self, seconds: f64) {
        let _ = tokio::time::timeout(Duration::from_secs_f64(seconds), self.wake.notified()).await;
    }

    // --- finding them ---

    pub fn reach_of(&self, channel: Option<&str>, settings: &ScenarioSettings) -> Option<Reach> {
        match settings.scope {
            Scope::Agent => Some(Reach::default()),
            Scope::Channel => channel.map(|ch| Reach {
                channel: Some(ch.to_string()),
                plugin: None,
            }),
            Scope::Plugin => {
                let ch = channel?;
                let plugin = self.channels.channel_plugin(ch)?;
                Some(Reach {
                    channel: None,
                    plugin: Some(plugin),
                })
            }
        }
    }

    /// Semantic search when the embedding service answers; falls back to keyword search otherwise.
    pub async fn search(
        &self,
        question: &str,
        reach: &Reach,
        settings: &ScenarioSettings,
    ) -> anyhow::Result<Vec<Hit>> {
        let question = question.trim();
        let results = settings.results.max(1) as usize;
        let fetch_limit = results.saturating_mul(3);

        if let Some(service) = self.services.embeddings() {
            match service.embed_query(question, QUERY_TIMEOUT_S).await {
                Ok((vector, space)) => {
                    self.set_embedding_error(None);
                    let meaning = self
                        .episodes
                        .search_vector(
                            &space,
                            &vector,
                            reach,
                            fetch_limit,
                            settings.min_similarity,
                        )
                        .await?;
                    return Ok(best(meaning, results));
                }
                Err(err) => {
                    self.set_embedding_error(Some(err.0));
                }
            }
        }

        let qterms = query_terms(question);
        let word_hits = self
            .episodes
            .search_words(&qterms, reach, fetch_limit)
            .await?;
        Ok(best(word_hits, results))
    }

    pub async fn counts(&self) -> anyhow::Result<(Counts, bool)> {
        let space = match self.services.embeddings() {
            Some(svc) => svc.space().await,
            None => None,
        };
        let connected = space.is_some();
        let counts = self.episodes.counts(space.as_deref()).await?;
        Ok((counts, connected))
    }

    // --- what the agent sees ---

    pub async fn examples_for(
        &self,
        channel: Option<&str>,
        question: &str,
    ) -> anyhow::Result<Option<String>> {
        let settings = self.settings_mgr.load().await?;
        let wanted = &settings.scenarios;
        let channel_setting = channel.and_then(|ch| settings.channels.get(ch));
        if !wanted.enabled || channel_setting.is_some_and(|c| !c.use_scenarios) {
            return Ok(None);
        }
        let Some(reach) = self.reach_of(channel, wanted) else {
            return Ok(None);
        };
        if question.trim().chars().count() < MIN_QUESTION_CHARS {
            return Ok(None);
        }
        let hits = self.search(question, &reach, wanted).await?;
        if hits.is_empty() {
            Ok(None)
        } else {
            Ok(Some(render(&hits)))
        }
    }

    pub fn tool(self: &Arc<Self>) -> Arc<dyn ToolHandler> {
        Arc::new(ScenarioSearchTool::new(Arc::clone(self)))
    }

    pub fn hook(self: &Arc<Self>) -> Arc<dyn PreModelHook> {
        Arc::new(ScenarioExamplesHook::new(Arc::clone(self)))
    }
}

pub struct ScenarioSearchTool {
    spec: ToolSpecMeta,
    scenarios: Arc<Scenarios>,
}

impl ScenarioSearchTool {
    pub fn new(scenarios: Arc<Scenarios>) -> Self {
        let spec = ToolSpecMeta {
            name: "scenario_search".to_string(),
            description: "Tìm các cuộc trò chuyện trước đây mà chủ tài khoản đã xử lý một tình huống giống (người đối thoại hỏi gì, chủ tài khoản đáp ra sao). Dùng để học cách đáp, không để lấy số liệu: số liệu mới nhất lấy từ kho tri thức hoặc công cụ.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "minLength": 3,
                        "maxLength": 300,
                        "description": "Điều người đối thoại hỏi hoặc tình huống cần xử lý, bằng lời của người đối thoại."
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
            timeout_s: QUERY_TIMEOUT_S + 3.0,
            max_result_chars: SHOWN_CHARS + 400,
            read_only: true,
            prompt_args: Vec::new(),
            network: ToolNetwork::Internal,
        };
        Self { spec, scenarios }
    }
}

#[async_trait]
impl ToolHandler for ScenarioSearchTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        if let Some(policy) = self.scenarios.services.persona_policy() {
            if !policy
                .resolve_turn(
                    ctx.channel.as_deref(),
                    ctx.conversation_id.as_deref(),
                    ctx.user_id.as_deref(),
                    ctx.is_group,
                )
                .allow_scenarios
            {
                return ToolOutput::ok("Bản thể giao tiếp hiện tại không sử dụng kịch bản mẫu CSKH.");
            }
        }
        let Some(query) = args.get("query").and_then(Value::as_str) else {
            return ToolOutput::err("Thiếu tham số query.");
        };
        let len = query.chars().count();
        if !(3..=300).contains(&len) {
            return ToolOutput::err("Tham số query phải có độ dài từ 3 đến 300 ký tự.");
        }
        match self
            .scenarios
            .examples_for(ctx.channel.as_deref(), query)
            .await
        {
            Ok(Some(text)) => ToolOutput::ok(text),
            Ok(None) => ToolOutput::ok("Chưa có kịch bản nào gần giống tình huống này."),
            Err(err) => ToolOutput::err(format!("Không tìm được kịch bản: {err}")),
        }
    }
}

pub struct ScenarioExamplesHook {
    scenarios: Arc<Scenarios>,
}

impl ScenarioExamplesHook {
    pub fn new(scenarios: Arc<Scenarios>) -> Self {
        Self { scenarios }
    }
}

#[async_trait]
impl PreModelHook for ScenarioExamplesHook {
    fn name(&self) -> &str {
        "scenario_examples"
    }

    fn timeout_s(&self) -> f64 {
        QUERY_TIMEOUT_S + 2.0
    }

    async fn run(&self, mut request: LlmRequest, ctx: &HookContext) -> anyhow::Result<LlmRequest> {
        if let Some(policy) = self.scenarios.services.persona_policy() {
            if !policy
                .resolve_turn(
                    ctx.channel.as_deref(),
                    ctx.conversation_id.as_deref(),
                    ctx.user_id.as_deref(),
                    ctx.is_group,
                )
                .allow_scenarios
            {
                return Ok(request);
            }
        }
        let Some(index) = question_index(&request.messages) else {
            return Ok(request);
        };
        let question = question_text(&request.messages[index]);
        let key = (ctx.session_id.clone(), question.clone());

        let cached = self
            .scenarios
            .cache
            .lock()
            .ok()
            .and_then(|c| c.get(&key));

        let block = match cached {
            Some(found) => found,
            None => {
                let computed = self
                    .scenarios
                    .examples_for(ctx.channel.as_deref(), &question)
                    .await?;
                if let Ok(mut c) = self.scenarios.cache.lock() {
                    c.insert(key, computed.clone());
                }
                computed
            }
        };

        if let Some(text) = block {
            request.messages[index].blocks.push(Block::Text {
                text: format!("\n\n{text}"),
            });
        }

        Ok(request)
    }
}

pub struct CutJob(pub Arc<Scenarios>);

#[async_trait]
impl PluginJobRunner for CutJob {
    async fn run(&self) {
        self.0.keep_cutting().await;
    }
}

pub struct EmbedJob(pub Arc<Scenarios>);

#[async_trait]
impl PluginJobRunner for EmbedJob {
    async fn run(&self) {
        self.0.keep_embedding().await;
    }
}

fn best(mut hits: Vec<Hit>, results: usize) -> Vec<Hit> {
    hits.sort_by(|a, b| {
        let rank_a = a.score + REPEAT_BONUS * ((a.episode.repeats - 1).clamp(0, 5) as f64);
        let rank_b = b.score + REPEAT_BONUS * ((b.episode.repeats - 1).clamp(0, 5) as f64);
        rank_b.total_cmp(&rank_a)
    });
    hits.truncate(results);
    hits
}

fn question_index(messages: &[Message]) -> Option<usize> {
    (0..messages.len()).rev().find(|&i| {
        messages[i].role == Role::User
            && messages[i]
                .blocks
                .iter()
                .any(|b| matches!(b, Block::Text { .. }))
    })
}

fn question_text(message: &Message) -> String {
    for b in &message.blocks {
        if let Block::Text { text } = b {
            return text.clone();
        }
    }
    String::new()
}

/// Formats matched scenarios for the agent prompt, capped to `SHOWN_CHARS`.
pub fn render(hits: &[Hit]) -> String {
    let mut parts: Vec<String> = vec![HEAD.to_string()];
    let mut size: usize = HEAD.chars().count();

    for (idx, hit) in hits.iter().enumerate() {
        let number = idx + 1;
        let seen = if hit.episode.repeats > 1 {
            format!(" (đã gặp {} lần)", hit.episode.repeats)
        } else {
            String::new()
        };
        let mut lines: Vec<String> = vec![format!("### Kịch bản {number}{seen}")];
        for (role, text) in &hit.episode.transcript {
            let who = if role == "customer" {
                "Người đối thoại"
            } else {
                "Chủ tài khoản"
            };
            let snippet: String = text.chars().take(LINE_CHARS).collect();
            lines.push(format!("{who}: {snippet}"));
        }
        let block = lines.join("\n");
        let block_len = block.chars().count();
        if size + block_len > SHOWN_CHARS && number > 1 {
            break;
        }
        parts.push(block);
        size += block_len;
    }

    parts.join("\n\n")
}
