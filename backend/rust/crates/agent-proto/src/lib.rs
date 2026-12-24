//! Frozen shared contracts, data models, and async traits for the pure-Rust CNB Agent workspace.

use std::any::Any;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::ops::{Add, AddAssign};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::future::Future;

use async_trait::async_trait;
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use thiserror::Error;

pub mod elide;
pub mod roles;
pub use roles::*;

pub const DEFAULT_TENANT: &str = "default";
pub const MAX_SESSION_ID_CHARS: usize = 200;
pub const PROACTIVE: &str = "proactive";
pub const THREAD_TYPE: &str = "thread_type";
pub const GROUP: &str = "group";
pub const EMBEDDINGS_SERVICE: &str = "embeddings";
pub const JUDGE_SERVICE: &str = "judge";
pub const ROLE_DIRECTORY_SERVICE: &str = "role_directory";
pub const CHANNEL_POLICY_SERVICE: &str = "channel_policy";
pub const PERSONA_POLICY_SERVICE: &str = "persona_policy";
pub const TOKEN_METER_SERVICE: &str = "token_meter";
pub const ROLE_DELEGATOR_SERVICE: &str = "role_delegator";
/// Trần độ dài lời giao việc (ký tự Unicode).
pub const MAX_DELEGATE_TASK_CHARS: usize = 4_000;
/// Trần cứng của một lần giao việc, tính cả bước kiểm (giây).
pub const DELEGATE_HARD_S: f64 = 90.0;

pub fn valid_channel_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

pub fn in_group(metadata: &BTreeMap<String, String>) -> bool {
    metadata.get(THREAD_TYPE).is_some_and(|v| v == GROUP)
}

pub fn session_id_for(
    agent: &str,
    channel: &str,
    conversation_id: &str,
    epoch: i32,
) -> anyhow::Result<String> {
    if !valid_channel_name(agent) {
        anyhow::bail!("invalid agent name {agent:?}: use a-z, 0-9, '_' or '-'");
    }
    if !valid_channel_name(channel) {
        anyhow::bail!("invalid channel name {channel:?}: use a-z, 0-9, '_' or '-'");
    }
    if conversation_id.is_empty() || epoch < 0 {
        anyhow::bail!("a session needs a conversation id and an epoch of 0 or more");
    }
    let raw = format!("{agent}:{channel}:{conversation_id}:{epoch}");
    if raw.len() <= MAX_SESSION_ID_CHARS {
        return Ok(raw);
    }
    let mut hasher = Sha256::new();
    hasher.update(conversation_id.as_bytes());
    let digest = hex::encode(hasher.finalize());
    Ok(format!("{agent}:{channel}:#{}:{epoch}", &digest[..40]))
}

pub fn split_reply(text: &str, max_chars: Option<usize>) -> Vec<String> {
    let mut rest = text.trim();
    if rest.is_empty() {
        return Vec::new();
    }
    let Some(limit) = max_chars else {
        return vec![rest.to_string()];
    };
    if limit == 0 {
        return Vec::new();
    }
    let mut parts = Vec::new();
    while rest.chars().count() > limit {
        let byte_limit = rest
            .char_indices()
            .nth(limit)
            .map(|(idx, _)| idx)
            .unwrap_or(rest.len());
        let window_end = rest
            .char_indices()
            .nth(limit + 1)
            .map(|(idx, _)| idx)
            .unwrap_or(rest.len());
        let window = &rest[..window_end];
        let cut_cand = ["\n\n", "\n", " "]
            .iter()
            .filter_map(|sep| window.rfind(sep))
            .max();
        let half_bytes = rest
            .char_indices()
            .nth(limit / 2)
            .map(|(idx, _)| idx)
            .unwrap_or(0);
        let cut = match cut_cand {
            Some(pos) if pos >= half_bytes && pos > 0 => pos,
            _ => byte_limit,
        };
        let head = rest[..cut].trim_end();
        if !head.is_empty() {
            parts.push(head.to_string());
        }
        rest = rest[cut..].trim_start();
    }
    if !rest.is_empty() {
        parts.push(rest.to_string());
    }
    parts
}

// ============================================================================
// Messages & Model Types (100% JSON-compatible with Postgres agent_rt.agent_message)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Text {
        text: String,
    },
    Thinking {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        redacted_data: Option<String>,
    },
    ToolUse {
        id: String,
        name: String,
        #[serde(default)]
        args: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        raw_args: Option<String>,
        #[serde(default)]
        provider_meta: Map<String, Value>,
    },
    ToolResult {
        tool_use_id: String,
        name: String,
        content: String,
        #[serde(default)]
        is_error: bool,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: i64,
    #[serde(default)]
    pub output_tokens: i64,
    #[serde(default)]
    pub cache_read_tokens: i64,
    #[serde(default)]
    pub cache_write_tokens: i64,
    #[serde(default)]
    pub reasoning_tokens: i64,
}

impl Add for Usage {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self {
            input_tokens: self.input_tokens + rhs.input_tokens,
            output_tokens: self.output_tokens + rhs.output_tokens,
            cache_read_tokens: self.cache_read_tokens + rhs.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens + rhs.cache_write_tokens,
            reasoning_tokens: self.reasoning_tokens + rhs.reasoning_tokens,
        }
    }
}

impl AddAssign for Usage {
    fn add_assign(&mut self, rhs: Self) {
        self.input_tokens += rhs.input_tokens;
        self.output_tokens += rhs.output_tokens;
        self.cache_read_tokens += rhs.cache_read_tokens;
        self.cache_write_tokens += rhs.cache_write_tokens;
        self.reasoning_tokens += rhs.reasoning_tokens;
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub blocks: Vec<Block>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

impl Message {
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            blocks: vec![Block::Text { text: text.into() }],
            usage: None,
        }
    }

    pub fn assistant(blocks: Vec<Block>, usage: Option<Usage>) -> Self {
        Self {
            role: Role::Assistant,
            blocks,
            usage,
        }
    }

    pub fn tool_results(blocks: Vec<Block>) -> Self {
        Self {
            role: Role::Tool,
            blocks,
            usage: None,
        }
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        for b in &self.blocks {
            if let Block::Text { text } = b {
                out.push_str(text);
            }
        }
        out
    }

    pub fn has_tool_uses(&self) -> bool {
        self.blocks.iter().any(|b| matches!(b, Block::ToolUse { .. }))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    Off,
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenAIDialect {
    Openai,
    Deepseek,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Provider {
    #[serde(rename = "openai-compatible")]
    OpenaiCompatible,
    #[serde(rename = "anthropic")]
    Anthropic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    End,
    ToolUse,
    MaxTokens,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmRequest {
    pub system: String,
    pub messages: Vec<Message>,
    #[serde(default)]
    pub tools: Vec<ToolSchema>,
    #[serde(default = "default_max_output_tokens")]
    pub max_output_tokens: u32,
    #[serde(default)]
    pub reasoning: Option<ReasoningEffort>,
}

fn default_max_output_tokens() -> u32 {
    2048
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssistantResult {
    pub message: Message,
    pub stop_reason: StopReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelErrorKind {
    Config,
    Auth,
    RateLimit,
    ContextOverflow,
    Transient,
    EmptyResponse,
    Unknown,
}

impl fmt::Display for ModelErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Config => "config",
            Self::Auth => "auth",
            Self::RateLimit => "rate_limit",
            Self::ContextOverflow => "context_overflow",
            Self::Transient => "transient",
            Self::EmptyResponse => "empty_response",
            Self::Unknown => "unknown",
        };
        f.write_str(s)
    }
}

#[derive(Debug, Clone, Error)]
#[error("{message}")]
pub struct ModelError {
    pub kind: ModelErrorKind,
    pub message: String,
    pub retry_after_s: Option<f64>,
    pub field: Option<String>,
}

impl ModelError {
    pub fn new(kind: ModelErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            retry_after_s: None,
            field: None,
        }
    }

    pub fn config(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            kind: ModelErrorKind::Config,
            message: message.into(),
            retry_after_s: None,
            field: Some(field.into()),
        }
    }

    pub fn with_retry_after(mut self, retry_after_s: Option<f64>) -> Self {
        self.retry_after_s = retry_after_s;
        self
    }
}

pub trait StreamSink: Send + Sync {
    fn text(&self, delta: &str);
    fn thinking(&self, delta: &str);
}

#[async_trait]
pub trait ModelClient: Send + Sync {
    async fn complete(
        &self,
        request: &LlmRequest,
        sink: Option<&dyn StreamSink>,
    ) -> Result<AssistantResult, ModelError>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelSettings {
    pub provider: Provider,
    pub model: String,
    pub api_key: String,
    pub base_url: Option<String>,
    pub timeout_s: f64,
    pub reasoning: Option<ReasoningEffort>,
    pub dialect: Option<OpenAIDialect>,
    pub window_tokens: Option<i64>,
}

#[async_trait]
pub trait ModelRouter: Send + Sync {
    async fn current(&self) -> Result<Arc<dyn ModelClient>, ModelError>;
    async fn by_entry(&self, entry_id: Option<&str>) -> Result<Arc<dyn ModelClient>, ModelError>;
    async fn current_settings(&self) -> ModelSettings;
}

// ============================================================================
// Channels, Inbound/Outbound & Observers
// ============================================================================

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TrustedContext {
    #[serde(default)]
    pub identity_verified: bool,
    #[serde(default)]
    pub confirmed: bool,
    #[serde(default)]
    pub facts: BTreeMap<String, String>,
    #[serde(default)]
    pub mock_tool_results: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboundMessage {
    pub channel: String,
    pub conversation_id: String,
    pub user_id: String,
    pub message_id: String,
    pub text: String,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
    #[serde(default)]
    pub trusted: Option<TrustedContext>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChannelCapabilities {
    pub max_text_chars: Option<usize>,
    pub markdown: bool,
    pub streaming: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutboundMessage {
    pub conversation_id: String,
    pub text: String,
    pub user_id: Option<String>,
    pub reply_to: Option<String>,
    pub part: usize,
    pub parts: usize,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

#[derive(Debug, Error)]
#[error("{message}")]
pub struct ChannelSendError {
    pub message: String,
    pub retryable: bool,
    pub retry_after_s: Option<f64>,
}

impl ChannelSendError {
    pub fn retryable(message: impl Into<String>, retry_after_s: Option<f64>) -> Self {
        Self {
            message: message.into(),
            retryable: true,
            retry_after_s,
        }
    }

    pub fn permanent(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: false,
            retry_after_s: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Inbound,
    Own,
    Agent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObservedMessage {
    pub channel: String,
    pub conversation_id: String,
    pub sender_id: String,
    pub message_id: String,
    pub text: String,
    pub origin: Origin,
    pub is_group: bool,
    pub sender_name: String,
    pub user_id: String,
    pub answered: bool,
    pub at: DateTime<Utc>,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

#[async_trait]
pub trait ChannelReceiver: Send + Sync {
    async fn receive(&self, message: InboundMessage) -> anyhow::Result<()>;
}

pub type TypingNotify = Arc<dyn Fn(String) + Send + Sync>;

#[async_trait]
pub trait ChannelAdapter: Send + Sync {
    fn name(&self) -> &str;
    fn capabilities(&self) -> ChannelCapabilities;
    async fn start(&self, receiver: Arc<dyn ChannelReceiver>) -> anyhow::Result<()>;
    async fn stop(&self) -> anyhow::Result<()>;
    async fn send(&self, message: OutboundMessage) -> Result<(), ChannelSendError>;

    async fn typing(
        &self,
        _conversation_id: &str,
        _metadata: &BTreeMap<String, String>,
    ) -> anyhow::Result<()> {
        Ok(())
    }

    fn set_typing_notify(&self, _notify: TypingNotify) {}

    fn listens_to(&self, _conversation_id: &str, _metadata: &BTreeMap<String, String>) -> bool {
        true
    }

    fn prepare(&self, text: &str) -> Option<String> {
        Some(text.to_string())
    }
}

#[async_trait]
pub trait MessageObserver: Send + Sync {
    async fn observe(&self, message: &ObservedMessage) -> anyhow::Result<()>;
}

// ============================================================================
// Tools & Hooks
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolNetwork {
    Internal,
    Internet,
}

impl Default for ToolNetwork {
    fn default() -> Self {
        Self::Internal
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolContext {
    pub session_id: String,
    pub tenant_id: String,
    pub agent: String,
    pub user_id: Option<String>,
    pub channel: Option<String>,
    pub conversation_id: Option<String>,
    pub is_group: bool,
    pub message_id: Option<String>,
    pub now: DateTime<Utc>,
    pub is_proactive: bool,
    pub case_turn_key: Option<String>,
    pub trusted: Option<TrustedContext>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolOutput {
    pub text: String,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default)]
    pub detail: Value,
}

impl ToolOutput {
    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
            detail: Value::Object(Map::new()),
        }
    }

    pub fn err(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
            detail: Value::Object(Map::new()),
        }
    }

    pub fn with_detail(mut self, detail: Value) -> Self {
        self.detail = detail;
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpecMeta {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    pub timeout_s: f64,
    pub max_result_chars: usize,
    pub read_only: bool,
    pub prompt_args: Vec<String>,
    pub network: ToolNetwork,
}

impl ToolSpecMeta {
    pub fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name.clone(),
            description: self.description.clone(),
            parameters: self.parameters.clone(),
        }
    }

    pub fn description_chars(&self) -> usize {
        self.description.chars().count()
    }
}

/// Ai được cầm một công cụ. Dữ liệu cho luật kiểm lúc dựng bảng nhân sự; không gửi cho model (H9).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolAudience {
    /// Mọi nhân sự, kể cả nhân sự phục vụ khách.
    #[default]
    Anyone,
    /// Chỉ nhân sự nội bộ: không mặc định, không chủ động, có khai kênh.
    Internal,
}

/// Trần độ dài mô tả công cụ, đếm theo ký tự Unicode. Vượt thì cảnh báo lúc khởi động, không chặn.
pub const MAX_TOOL_DESCRIPTION_CHARS: usize = 300;

#[async_trait]
pub trait ToolHandler: Send + Sync {
    fn spec(&self) -> &ToolSpecMeta;
    /// Đối tượng dùng; mặc định `Anyone`. Công cụ chỉ dành nội bộ ghi đè thành `Internal`.
    fn audience(&self) -> ToolAudience {
        ToolAudience::Anyone
    }
    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput;
}

#[derive(Debug, Clone)]
pub struct HookContext {
    pub tenant_id: String,
    pub session_id: String,
    pub user_id: Option<String>,
    pub step: usize,
    pub channel: Option<String>,
    pub conversation_id: Option<String>,
    pub is_group: bool,
}

#[derive(Debug, Clone)]
pub enum ToolDecision {
    Allow,
    Deny { reason: String, hook: String },
    Rewrite(Value),
}

#[async_trait]
pub trait PreModelHook: Send + Sync {
    fn name(&self) -> &str;
    fn timeout_s(&self) -> f64 {
        5.0
    }
    async fn run(&self, request: LlmRequest, ctx: &HookContext) -> anyhow::Result<LlmRequest>;
}

#[async_trait]
pub trait PostModelHook: Send + Sync {
    fn name(&self) -> &str;
    fn timeout_s(&self) -> f64 {
        5.0
    }
    async fn run(&self, result: AssistantResult, ctx: &HookContext)
        -> anyhow::Result<AssistantResult>;
}

#[async_trait]
pub trait PreToolHook: Send + Sync {
    fn name(&self) -> &str;
    fn timeout_s(&self) -> f64 {
        5.0
    }
    async fn run(
        &self,
        use_id: &str,
        tool_name: &str,
        args: &Value,
        spec: &ToolSpecMeta,
        ctx: &HookContext,
    ) -> anyhow::Result<ToolDecision>;
}

#[async_trait]
pub trait PostToolHook: Send + Sync {
    fn name(&self) -> &str;
    fn timeout_s(&self) -> f64 {
        5.0
    }
    async fn run(
        &self,
        use_id: &str,
        tool_name: &str,
        args: &Value,
        spec: Option<&ToolSpecMeta>,
        result: Block,
        ctx: &HookContext,
    ) -> anyhow::Result<Block>;
}

// ============================================================================
// Prompt, Context, Memory, SessionStore & Trace
// ============================================================================

#[derive(Debug, Clone)]
pub struct PromptEnv {
    pub agent_name: String,
    pub persona: String,
    pub timezone: String,
    pub tool_names: Vec<String>,
    pub rules: String,
}

#[derive(Debug, Clone, Default)]
pub struct SessionData {
    pub agent_notes: Vec<String>,
    pub user_notes: Vec<String>,
    pub hide_agent_memory: bool,
    pub hide_user_memory: bool,
}

#[derive(Debug, Clone)]
pub struct TurnInfo {
    pub now: DateTime<Utc>,
    pub channel: Option<String>,
    pub trusted: Option<TrustedContext>,
    pub is_group: bool,
    pub sender_name: Option<String>,
    pub account_owner_name: Option<String>,
    pub user_id: Option<String>,
    pub conversation_id: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct StepInfo {
    pub step: usize,
    pub max_steps: usize,
    pub final_call: bool,
}

pub trait SessionSectionProvider: Send + Sync {
    fn name(&self) -> &str;
    fn render(&self, env: &PromptEnv, data: &SessionData) -> Option<String>;
}

pub trait TurnSectionProvider: Send + Sync {
    fn name(&self) -> &str;
    fn render(&self, env: &PromptEnv, turn: &TurnInfo) -> Option<String>;
}

pub trait StepSectionProvider: Send + Sync {
    fn name(&self) -> &str;
    fn render(&self, env: &PromptEnv, turn: &TurnInfo, step: &StepInfo) -> Option<String>;
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryTarget {
    Agent,
    User,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MemoryKey {
    pub tenant_id: String,
    pub agent: String,
    pub target: MemoryTarget,
    pub user_id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StoredNotes {
    pub text: String,
    pub version: i32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct MemoryLimits {
    pub agent_chars: usize,
    pub user_chars: usize,
}

impl Default for MemoryLimits {
    fn default() -> Self {
        Self {
            agent_chars: 2200,
            user_chars: 1375,
        }
    }
}

#[async_trait]
pub trait MemoryBackend: Send + Sync {
    async fn load(&self, key: &MemoryKey) -> anyhow::Result<StoredNotes>;
    async fn save(
        &self,
        key: &MemoryKey,
        text: &str,
        expected_version: i32,
    ) -> anyhow::Result<bool>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredPrompt {
    pub text: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionRecord {
    pub summary: String,
    pub first_kept: usize,
}

#[async_trait]
pub trait SessionStore: Send + Sync {
    async fn load(&self, tenant_id: &str, session_id: &str) -> anyhow::Result<Vec<Message>>;
    async fn append(
        &self,
        tenant_id: &str,
        session_id: &str,
        message: &Message,
    ) -> anyhow::Result<()>;
    async fn load_prompt(
        &self,
        tenant_id: &str,
        session_id: &str,
    ) -> anyhow::Result<Option<StoredPrompt>>;
    async fn save_prompt(
        &self,
        tenant_id: &str,
        session_id: &str,
        prompt: &StoredPrompt,
    ) -> anyhow::Result<()>;
    async fn load_compaction(
        &self,
        tenant_id: &str,
        session_id: &str,
    ) -> anyhow::Result<Option<CompactionRecord>>;
    async fn save_compaction(
        &self,
        tenant_id: &str,
        session_id: &str,
        record: &CompactionRecord,
    ) -> anyhow::Result<()>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceStop {
    Completed,
    MaxSteps,
    Deadline,
    Budget,
    Loop,
    Graph,
    Error,
}

impl fmt::Display for TraceStop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Completed => "completed",
            Self::MaxSteps => "max_steps",
            Self::Deadline => "deadline",
            Self::Budget => "budget",
            Self::Loop => "loop",
            Self::Graph => "graph",
            Self::Error => "error",
        };
        f.write_str(s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    ModelCall,
    ModelRetry,
    ToolCall,
    Guard,
    Inbox,
    Compaction,
    MemoryFlush,
    Repair,
    Node,
}

impl fmt::Display for EventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::ModelCall => "model_call",
            Self::ModelRetry => "model_retry",
            Self::ToolCall => "tool_call",
            Self::Guard => "guard",
            Self::Inbox => "inbox",
            Self::Compaction => "compaction",
            Self::MemoryFlush => "memory_flush",
            Self::Repair => "repair",
            Self::Node => "node",
        };
        f.write_str(s)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceEvent {
    pub kind: EventKind,
    pub step: i32,
    pub duration_s: f64,
    pub name: String,
    pub is_error: bool,
    pub detail: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnTrace {
    pub turn_id: String,
    pub tenant_id: String,
    pub session_id: String,
    pub user_id: Option<String>,
    pub channel: Option<String>,
    pub started_at: DateTime<Utc>,
    pub duration_s: f64,
    pub stop: TraceStop,
    pub steps: i32,
    pub usage: Usage,
    pub compactions: i32,
    pub error_kind: Option<String>,
    pub events: Vec<TraceEvent>,
}

#[async_trait]
pub trait Tracer: Send + Sync {
    async fn record(&self, trace: &TurnTrace) -> anyhow::Result<()>;
}

pub trait TurnObserver: Send + Sync {
    fn text(&self, _delta: &str) {}
    fn thinking(&self, _delta: &str) {}
    fn tool_start(&self, _name: &str, _args: &Value) {}
    fn tool_end(&self, _name: &str, _is_error: bool) {}
    fn retry(&self, _reason: &str) {}
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnResult {
    pub text: String,
    pub trace: TurnTrace,
    pub messages_added: usize,
}

// ============================================================================
// Graph Edges, Turn Graphs & Case Specs
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeOn {
    Ok,
    Error,
}

impl Default for EdgeOn {
    fn default() -> Self {
        Self::Ok
    }
}

pub type EdgePredicate = Arc<dyn Fn(&Value) -> bool + Send + Sync>;

#[derive(Clone)]
pub struct Edge {
    pub src: String,
    pub dst: String,
    pub when: Option<EdgePredicate>,
    pub counter: Option<String>,
    pub on: EdgeOn,
}

impl fmt::Debug for Edge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Edge")
            .field("src", &self.src)
            .field("dst", &self.dst)
            .field("has_when", &self.when.is_some())
            .field("counter", &self.counter)
            .field("on", &self.on)
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct TurnView {
    pub user_text: String,
    pub history: Vec<Message>,
    pub draft: String,
    pub tool_texts: Vec<String>,
    pub now: DateTime<Utc>,
    pub channel: Option<String>,
    pub is_group: bool,
}

#[derive(Debug, Clone, Default)]
pub struct TurnStepDecision {
    pub patch: Map<String, Value>,
    pub note: String,
}

#[derive(Debug, Clone)]
pub struct ModelOutcome {
    pub text: String,
    pub tool_texts: Vec<String>,
}

#[async_trait]
pub trait CodeStepRunner: Send + Sync {
    async fn run(&self, state: &Value, view: &TurnView) -> anyhow::Result<TurnStepDecision>;
}

pub type StateTextFn = Arc<dyn Fn(&Value) -> String + Send + Sync>;
pub type StatePatchFn = Arc<dyn Fn(&Value, &ModelOutcome) -> Map<String, Value> + Send + Sync>;

#[async_trait]
pub trait TurnActiveCheck: Send + Sync {
    async fn is_active(&self) -> bool;
}

#[derive(Clone)]
pub enum TurnStep {
    Code {
        id: String,
        runner: Arc<dyn CodeStepRunner>,
    },
    Model {
        id: String,
        instruction: StateTextFn,
        tools: Option<Vec<String>>,
        max_steps: usize,
        keep: bool,
        after: Option<StatePatchFn>,
    },
    Send {
        id: String,
        text: Option<StateTextFn>,
    },
}

impl TurnStep {
    pub fn id(&self) -> &str {
        match self {
            Self::Code { id, .. } | Self::Model { id, .. } | Self::Send { id, .. } => id,
        }
    }
}

#[derive(Clone)]
pub struct TurnGraphSpec {
    pub name: String,
    pub initial_state: Value,
    pub state_fields: Vec<String>,
    pub start: String,
    pub nodes: Vec<TurnStep>,
    pub edges: Vec<Edge>,
    pub counters: BTreeMap<String, usize>,
    pub max_nodes: usize,
    pub active: Option<Arc<dyn TurnActiveCheck>>,
}

impl fmt::Debug for TurnGraphSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TurnGraphSpec")
            .field("name", &self.name)
            .field("start", &self.start)
            .field("nodes_count", &self.nodes.len())
            .field("edges_count", &self.edges.len())
            .field("max_nodes", &self.max_nodes)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseStatus {
    Open,
    Waiting,
    NeedsHuman,
    Done,
    Stopped,
}

impl CaseStatus {
    pub fn is_live(&self) -> bool {
        matches!(self, Self::Open | Self::Waiting | Self::NeedsHuman)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Waiting => "waiting",
            Self::NeedsHuman => "needs_human",
            Self::Done => "done",
            Self::Stopped => "stopped",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitFor {
    Customer,
    Clock,
    Event,
}

impl WaitFor {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Customer => "customer",
            Self::Clock => "clock",
            Self::Event => "event",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerKind {
    Clock,
    CustomerMessage,
    Event,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trigger {
    pub kind: TriggerKind,
    pub event: Option<String>,
}

#[derive(Debug, Clone)]
pub struct StopRules {
    pub max_turns: i32,
    pub max_proactive: i32,
    pub max_age: Duration,
    pub counters: BTreeMap<String, i32>,
}

impl Default for StopRules {
    fn default() -> Self {
        Self {
            max_turns: 6,
            max_proactive: 2,
            max_age: Duration::days(14),
            counters: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Budget {
    pub per_person_per_day: i32,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            per_person_per_day: 2,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CaseDecision {
    pub next: Option<String>,
    pub wait_for: Option<WaitFor>,
    pub wake_at: Option<DateTime<Utc>>,
    pub done: Option<String>,
    pub stop: Option<String>,
    #[serde(default)]
    pub patch: Map<String, Value>,
    #[serde(default)]
    pub note: String,
}

#[async_trait]
pub trait CaseCodeNodeRunner: Send + Sync {
    async fn run(&self, state: &Value, now: DateTime<Utc>) -> anyhow::Result<CaseDecision>;
}

pub type CaseInstructionFn = Arc<dyn Fn(&Value, DateTime<Utc>) -> String + Send + Sync>;
pub type CaseStopIfFn = Arc<dyn Fn(&Value, &str) -> Option<String> + Send + Sync>;

#[derive(Clone)]
pub enum CaseNode {
    Code {
        id: String,
        runner: Arc<dyn CaseCodeNodeRunner>,
    },
    Turn {
        id: String,
        instruction: CaseInstructionFn,
        look_again: Option<Duration>,
    },
}

impl CaseNode {
    pub fn id(&self) -> &str {
        match self {
            Self::Code { id, .. } | Self::Turn { id, .. } => id,
        }
    }
}

#[derive(Clone)]
pub struct CaseSpec {
    pub kind: String,
    pub initial_state: Value,
    pub state_fields: Vec<String>,
    pub goal: StateTextFn,
    pub triggers: Vec<Trigger>,
    pub start: String,
    pub nodes: Vec<CaseNode>,
    pub edges: Vec<Edge>,
    pub verify: StateTextFn,
    pub stop: StopRules,
    pub budget: Budget,
    pub stop_if: Option<CaseStopIfFn>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaseRecord {
    pub id: i64,
    pub tenant_id: String,
    pub agent: String,
    pub plugin: String,
    pub kind: String,
    pub key: String,
    pub channel: String,
    pub conversation_id: String,
    pub user_id: String,
    pub session_id: String,
    pub goal: String,
    pub status: CaseStatus,
    pub node: String,
    pub state: Value,
    pub wait_for: Option<WaitFor>,
    pub wake_at: Option<DateTime<Utc>>,
    pub deadline: Option<DateTime<Utc>>,
    pub turns: i32,
    pub proactive_sent: i32,
    pub end_reason: Option<String>,
    pub version: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub closed_at: Option<DateTime<Utc>>,
    pub pending: Option<Value>,
}

#[async_trait]
pub trait CaseServicePort: Send + Sync {
    async fn open_for(
        &self,
        plugin: &str,
        kind: &str,
        key: &str,
        channel: &str,
        conversation_id: &str,
        user_id: &str,
        state: Value,
    ) -> anyhow::Result<CaseRecord>;

    async fn wake_for(
        &self,
        plugin: &str,
        kind: &str,
        key: &str,
        patch: Option<Map<String, Value>>,
    ) -> anyhow::Result<bool>;

    async fn get_for(
        &self,
        plugin: &str,
        kind: &str,
        key: &str,
    ) -> anyhow::Result<Option<CaseRecord>>;

    async fn room_today(
        &self,
        plugin: &str,
        kind: &str,
        channel: &str,
        user_id: &str,
    ) -> anyhow::Result<i32>;

    async fn record_pending_decision(
        &self,
        case_id: i64,
        turn_key: &str,
        decision: CaseDecision,
    ) -> anyhow::Result<()>;
}

// ============================================================================
// Plugin Host, Cross-Plugin Services (plugin_kit) & Auth Contracts
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Principal {
    pub subject: String,
    pub scopes: Vec<String>,
}

#[async_trait]
pub trait Authenticator: Send + Sync {
    async fn authenticate(&self, bearer_token: &str) -> Option<Principal>;
}

#[async_trait]
pub trait PluginStorage: Send + Sync {
    async fn get(&self, key: &str) -> anyhow::Result<Option<Value>>;
    async fn put(&self, key: &str, value: &Value) -> anyhow::Result<()>;
    async fn delete(&self, key: &str) -> anyhow::Result<bool>;
    async fn list(&self, prefix: &str, limit: usize) -> anyhow::Result<Vec<(String, Value)>>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProactiveSent {
    pub counted: bool,
    pub note: String,
}

#[async_trait]
pub trait ProactiveSender: Send + Sync {
    async fn send_to(
        &self,
        channel: &str,
        conversation_id: &str,
        user_id: &str,
        message_id: &str,
        instruction: &str,
    ) -> anyhow::Result<ProactiveSent>;
}

#[async_trait]
pub trait ChatHistoryReader: Send + Sync {
    async fn read(
        &self,
        channel: &str,
        conversation_id: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<Message>>;
}

#[async_trait]
pub trait ChannelHost: Send + Sync {
    async fn register_channel(&self, plugin: &str, adapter: Arc<dyn ChannelAdapter>)
        -> anyhow::Result<()>;
    async fn unregister_channel(&self, plugin: &str, channel_name: &str) -> anyhow::Result<()>;
    fn channel_plugin(&self, channel: &str) -> Option<String>;
    async fn observe(&self, message: ObservedMessage);

    async fn send_outbound(&self, _channel: &str, _message: OutboundMessage) -> anyhow::Result<()> {
        anyhow::bail!("outbound send is not supported on this channel host")
    }
}

#[derive(Debug, Error)]
#[error("{0}")]
pub struct EmbeddingUnavailableError(pub String);

#[async_trait]
pub trait EmbeddingService: Send + Sync {
    async fn space(&self) -> Option<String>;
    async fn embed_documents(
        &self,
        texts: &[String],
        timeout_s: f64,
    ) -> Result<(Vec<Vec<f32>>, String), EmbeddingUnavailableError>;
    async fn embed_query(
        &self,
        text: &str,
        timeout_s: f64,
    ) -> Result<(Vec<f32>, String), EmbeddingUnavailableError>;
}

#[derive(Debug, Error)]
#[error("{0}")]
pub struct JudgeUnavailableError(pub String);

#[async_trait]
pub trait JudgeService: Send + Sync {
    async fn ready(&self) -> bool;
    async fn ask(
        &self,
        states: &[Value],
        questions: &Map<String, Value>,
        timeout_s: f64,
    ) -> Result<Vec<Value>, JudgeUnavailableError>;
}

/// Một nhân sự, đủ để hiện tên và so vai: `role` là tên plugin nhân sự, `title` là tên hiển thị.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RoleBrief {
    pub role: String,
    pub title: String,
}

/// Nhân sự nào phục vụ một kênh theo bảng đang chạy. `agent-server` cung cấp.
pub trait RoleDirectory: Send + Sync {
    /// `None`: làn không có nhân sự, hoặc chưa có bảng hợp lệ nào (đang khởi động).
    fn role_for(&self, channel: &str, proactive: bool) -> Option<RoleBrief>;
}

#[derive(Debug, Clone)]
pub struct DelegateReply {
    pub role: String,
    pub title: String,
    pub session_id: String,
    pub turn_id: String,
    pub text: String,
    pub stop: TraceStop,
    pub steps: i32,
}

#[derive(Debug, Error)]
pub enum DelegateError {
    #[error("Không giao việc được từ cuộc chat này.")]
    NotHere,
    #[error("Không giao được cho \"{role}\". Chỉ giao được cho: {allowed}.")]
    NotAllowed { role: String, allowed: String },
    #[error("Lời giao việc trống hoặc dài quá {0} ký tự.")]
    BadTask(usize),
    #[error("Đã giao đủ {0} việc trong lượt này. Trả lời bằng những gì đã có.")]
    Limit(u32),
    #[error("Không còn đủ thời gian trong lượt này để giao thêm việc. Trả lời bằng những gì đã có.")]
    NoTime,
    #[error("Nhân sự này đang làm một việc khác của cùng cuộc chat.")]
    Busy,
    #[error("Đã hết trần token trong ngày nên chưa giao việc.")]
    Budget,
    #[error("Quá {0} giây chưa xong nên đã dừng. Việc có thể đã tạo nháp hoặc đã gửi tin mà sổ chưa kịp ghi. Không tự giao lại: trước hết bảo người chat kiểm nháp đang chờ duyệt và cuộc chat với người nhận.")]
    Timeout(u32),
    #[error("Việc giao bị lỗi ({0}).")]
    Failed(String),
}

/// Giao việc giữa các nhân sự (H10). Cấp dưới là dữ liệu trong `RoleSpec::delegates`;
/// mọi điều kiện kiểm lại ngay trước khi chạy (H5). Máy chủ agent cung cấp.
#[async_trait]
pub trait RoleDelegator: Send + Sync {
    /// Cấp dưới mà nhân sự của lượt này được giao; rỗng khi không được giao ai.
    fn targets(&self, ctx: &ToolContext) -> Vec<RoleBrief>;
    async fn delegate(&self, ctx: &ToolContext, role: &str, task: &str)
        -> Result<DelegateReply, DelegateError>;
}

/// Chính sách theo kênh cho tin chủ động. Plugin giữ kênh cung cấp.
#[async_trait]
pub trait ChannelPolicy: Send + Sync {
    /// `None`: chưa biết (đang khởi động, kênh chưa lên, chưa chuyển đổi); hỏi lại sau.
    fn proactive_on(&self, channel: &str) -> Option<bool>;
    /// Đổi mọi `proactive: null` thành bật nếu có trong `on`, ngược lại tắt.
    /// `false`: chưa sẵn sàng, gọi lại sau. Không đụng giá trị đã đặt.
    async fn seed_proactive(&self, on: &[String]) -> anyhow::Result<bool>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutonomyMode {
    Auto,
    DraftSensitive,
    DraftAll,
}

impl Default for AutonomyMode {
    fn default() -> Self {
        Self::Auto
    }
}

impl AutonomyMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::DraftSensitive => "draft_sensitive",
            Self::DraftAll => "draft_all",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "draft_all" => Self::DraftAll,
            "draft_sensitive" => Self::DraftSensitive,
            _ => Self::Auto,
        }
    }
}

impl fmt::Display for AutonomyMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonaFacetDecision {
    pub group_role: String,
    pub allow_agent_memory: bool,
    pub allow_user_memory: bool,
    pub allow_kb: bool,
    #[serde(default)]
    pub kb_doc_prefixes: Vec<String>,
    pub allow_scenarios: bool,
    pub autonomy: AutonomyMode,
    #[serde(default)]
    pub sensitive_keywords: Vec<String>,
    /// Tên công cụ phải bớt khỏi lượt này. Chỉ thu hẹp danh sách của vai, không bao giờ thêm.
    #[serde(default)]
    pub blocked_tools: Vec<String>,
}

impl Default for PersonaFacetDecision {
    fn default() -> Self {
        Self {
            group_role: "owner".to_string(),
            allow_agent_memory: true,
            allow_user_memory: true,
            allow_kb: true,
            kb_doc_prefixes: Vec::new(),
            allow_scenarios: true,
            autonomy: AutonomyMode::Auto,
            sensitive_keywords: Vec::new(),
            blocked_tools: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutboundCheckInput {
    pub ingress_id: Option<i64>,
    pub channel: String,
    pub conversation_id: String,
    pub user_id: String,
    pub sender_name: String,
    pub is_group: bool,
    pub inbound_text: String,
    pub reply_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum OutboundDecision {
    Send,
    Hold { draft_id: String, reason: String },
}

#[async_trait]
pub trait PersonaPolicyPort: Send + Sync {
    fn resolve_turn(
        &self,
        channel: Option<&str>,
        conversation_id: Option<&str>,
        user_id: Option<&str>,
        is_group: bool,
    ) -> PersonaFacetDecision;

    async fn evaluate_outbound(&self, input: &OutboundCheckInput) -> OutboundDecision;
}

#[derive(Default)]
pub struct ServiceHub {
    services: RwLock<HashMap<String, Arc<dyn Any + Send + Sync>>>,
}

impl ServiceHub {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn provide_raw(&self, name: &str, service: Arc<dyn Any + Send + Sync>) {
        if let Ok(mut guard) = self.services.write() {
            guard.insert(name.to_string(), service);
        }
    }

    pub fn remove(&self, name: &str) {
        if let Ok(mut guard) = self.services.write() {
            guard.remove(name);
        }
    }

    pub fn get_raw(&self, name: &str) -> Option<Arc<dyn Any + Send + Sync>> {
        self.services
            .read()
            .ok()
            .and_then(|guard| guard.get(name).cloned())
    }

    pub fn provide_embeddings(&self, svc: Arc<dyn EmbeddingService>) {
        self.provide_raw(EMBEDDINGS_SERVICE, Arc::new(svc));
    }

    pub fn embeddings(&self) -> Option<Arc<dyn EmbeddingService>> {
        self.get_raw(EMBEDDINGS_SERVICE)
            .and_then(|v| v.downcast_ref::<Arc<dyn EmbeddingService>>().cloned())
    }

    pub fn provide_judge(&self, svc: Arc<dyn JudgeService>) {
        self.provide_raw(JUDGE_SERVICE, Arc::new(svc));
    }

    pub fn judge(&self) -> Option<Arc<dyn JudgeService>> {
        self.get_raw(JUDGE_SERVICE)
            .and_then(|v| v.downcast_ref::<Arc<dyn JudgeService>>().cloned())
    }

    pub fn provide_role_directory(&self, svc: Arc<dyn RoleDirectory>) {
        self.provide_raw(ROLE_DIRECTORY_SERVICE, Arc::new(svc));
    }

    pub fn role_directory(&self) -> Option<Arc<dyn RoleDirectory>> {
        self.get_raw(ROLE_DIRECTORY_SERVICE)
            .and_then(|v| v.downcast_ref::<Arc<dyn RoleDirectory>>().cloned())
    }

    pub fn provide_channel_policy(&self, svc: Arc<dyn ChannelPolicy>) {
        self.provide_raw(CHANNEL_POLICY_SERVICE, Arc::new(svc));
    }

    pub fn channel_policy(&self) -> Option<Arc<dyn ChannelPolicy>> {
        self.get_raw(CHANNEL_POLICY_SERVICE)
            .and_then(|v| v.downcast_ref::<Arc<dyn ChannelPolicy>>().cloned())
    }

    pub fn provide_persona_policy(&self, svc: Arc<dyn PersonaPolicyPort>) {
        self.provide_raw(PERSONA_POLICY_SERVICE, Arc::new(svc));
    }

    pub fn persona_policy(&self) -> Option<Arc<dyn PersonaPolicyPort>> {
        self.get_raw(PERSONA_POLICY_SERVICE)
            .and_then(|v| v.downcast_ref::<Arc<dyn PersonaPolicyPort>>().cloned())
    }

    pub fn provide_token_meter(&self, svc: Arc<dyn TokenMeter>) {
        self.provide_raw(TOKEN_METER_SERVICE, Arc::new(svc));
    }

    pub fn token_meter(&self) -> Option<Arc<dyn TokenMeter>> {
        self.get_raw(TOKEN_METER_SERVICE)
            .and_then(|v| v.downcast_ref::<Arc<dyn TokenMeter>>().cloned())
    }

    pub fn provide_role_delegator(&self, svc: Arc<dyn RoleDelegator>) {
        self.provide_raw(ROLE_DELEGATOR_SERVICE, Arc::new(svc));
    }

    pub fn role_delegator(&self) -> Option<Arc<dyn RoleDelegator>> {
        self.get_raw(ROLE_DELEGATOR_SERVICE)
            .and_then(|v| v.downcast_ref::<Arc<dyn RoleDelegator>>().cloned())
    }
}

pub type JobFuture = Pin<Box<dyn Future<Output = ()> + Send>>;

#[async_trait]
pub trait PluginJobRunner: Send + Sync {
    async fn run(&self);
}

#[derive(Clone)]
pub struct PluginBackgroundJob {
    pub plugin: String,
    pub name: String,
    pub runner: Arc<dyn PluginJobRunner>,
}

#[derive(Clone)]
pub struct PluginContext {
    pub plugin_name: String,
    pub tenant_id: String,
    pub agent_name: String,
    pub db: PgPool,
    pub storage: Arc<dyn PluginStorage>,
    pub secret_key_hex: String,
    pub data_dir: PathBuf,
    pub config: Map<String, Value>,
    pub env_secrets: BTreeMap<String, String>,
    pub models: Arc<dyn ModelRouter>,
    pub cases: Option<Arc<dyn CaseServicePort>>,
    pub proactive: Option<Arc<dyn ProactiveSender>>,
    pub history: Option<Arc<dyn ChatHistoryReader>>,
    pub channels: Arc<dyn ChannelHost>,
    pub services: Arc<ServiceHub>,
    pub self_url: Option<String>,
}

impl PluginContext {
    pub fn encrypt(&self, plaintext: &str) -> anyhow::Result<String> {
        Ok(secret_cipher::encrypt_with(&self.secret_key_hex, plaintext)?)
    }

    pub fn decrypt(&self, sealed: &str) -> anyhow::Result<String> {
        Ok(secret_cipher::decrypt_with(&self.secret_key_hex, sealed)?)
    }
}

#[derive(Default)]
pub struct PluginBundle {
    pub admin_routes: Option<Router>,
    pub hook_routes: Option<Router>,
    pub tools: Vec<Arc<dyn ToolHandler>>,
    pub session_sections: Vec<Arc<dyn SessionSectionProvider>>,
    pub turn_sections: Vec<Arc<dyn TurnSectionProvider>>,
    pub step_sections: Vec<Arc<dyn StepSectionProvider>>,
    pub pre_model_hooks: Vec<Arc<dyn PreModelHook>>,
    pub post_model_hooks: Vec<Arc<dyn PostModelHook>>,
    pub pre_tool_hooks: Vec<Arc<dyn PreToolHook>>,
    pub post_tool_hooks: Vec<Arc<dyn PostToolHook>>,
    pub authenticators: Vec<Arc<dyn Authenticator>>,
    pub observers: Vec<Arc<dyn MessageObserver>>,
    pub channels: Vec<Arc<dyn ChannelAdapter>>,
    pub turn_graph: Option<Arc<TurnGraphSpec>>,
    pub cases: Vec<Arc<CaseSpec>>,
    pub background_jobs: Vec<PluginBackgroundJob>,
    pub role: Option<RoleSpec>,
}

#[async_trait]
pub trait AgentPlugin: Send + Sync {
    fn name(&self) -> &str;
    async fn register(&self, ctx: PluginContext) -> anyhow::Result<PluginBundle>;
}

// ============================================================================
// Decoupled Inter-Crate Ports (enables all 8 shards to compile in parallel)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoopConfig {
    pub max_steps: usize,
    pub max_output_tokens: u32,
    pub reasoning: Option<ReasoningEffort>,
    pub max_parallel_tools: usize,
    pub max_tool_calls_per_step: usize,
    pub max_turn_s: Option<f64>,
    pub max_turn_tokens: Option<i64>,
    pub retry_max_attempts: usize,
    pub retry_base_delay_s: f64,
    pub retry_max_delay_s: f64,
    pub repeat_thresholds: Vec<usize>,
    pub stop_after_repeats: usize,
    pub error_streak_remind: usize,
    pub error_streak_stop: usize,
}

impl Default for LoopConfig {
    fn default() -> Self {
        Self {
            max_steps: 10,
            max_output_tokens: 2048,
            reasoning: None,
            max_parallel_tools: 4,
            max_tool_calls_per_step: 8,
            max_turn_s: Some(300.0),
            max_turn_tokens: None,
            retry_max_attempts: 3,
            retry_base_delay_s: 1.0,
            retry_max_delay_s: 16.0,
            repeat_thresholds: vec![3, 5, 8],
            stop_after_repeats: 10,
            error_streak_remind: 3,
            error_streak_stop: 5,
        }
    }
}

#[derive(Debug, Clone)]
pub struct BuiltContextBlock {
    pub system_prompt: String,
    pub prompt_fingerprint: String,
    pub context_block: String,
}

#[async_trait]
pub trait PromptEngine: Send + Sync {
    fn fingerprint(&self, env: &PromptEnv) -> String;
    async fn build_session_prompt(
        &self,
        env: &PromptEnv,
        data: &SessionData,
        section_names: &[String],
    ) -> anyhow::Result<StoredPrompt>;
    fn build_transient_context(
        &self,
        env: &PromptEnv,
        turn: &TurnInfo,
        step: &StepInfo,
        extra_notes: &[String],
    ) -> String;
    fn attach_context(&self, messages: &[Message], context_block: &str) -> Vec<Message>;
}

#[derive(Debug, Clone)]
pub struct CompactedHistory {
    pub messages: Vec<Message>,
    pub compacted: bool,
    pub record: Option<CompactionRecord>,
}

#[async_trait]
pub trait ContextCompactor: Send + Sync {
    fn estimate_request_tokens(
        &self,
        system: &str,
        messages: &[Message],
        tools: &[ToolSchema],
    ) -> usize;

    /// `turn_start` is the index of the running turn's first message (`messages.len()` when no
    /// turn is running). The threshold and the kept tail are measured on the history as the
    /// model will see it, with old tool results trimmed (`elide`); the returned messages and the
    /// stored history stay untrimmed.
    #[allow(clippy::too_many_arguments)]
    async fn prepare_history(
        &self,
        model: &dyn ModelClient,
        system: &str,
        messages: &[Message],
        tools: &[ToolSchema],
        existing: Option<&CompactionRecord>,
        max_output_tokens: u32,
        force: bool,
        turn_start: usize,
    ) -> anyhow::Result<CompactedHistory>;
}

#[derive(Debug, Clone)]
pub struct ToolExecutionResult {
    pub tool_use_id: String,
    pub name: String,
    pub block: Block,
    pub duration_s: f64,
    pub is_error: bool,
    pub blocked_by: Option<String>,
    pub detail: Value,
}

#[async_trait]
pub trait ToolExecutorPort: Send + Sync {
    fn schemas(&self, allowed: Option<&[String]>) -> Vec<ToolSchema>;
    fn spec_meta(&self, name: &str) -> Option<ToolSpecMeta>;
    async fn execute_batch(
        &self,
        calls: &[Block],
        ctx: &ToolContext,
        hook_ctx: &HookContext,
        allowed: Option<&[String]>,
    ) -> Vec<ToolExecutionResult>;
}

#[async_trait]
pub trait HookPipelinePort: Send + Sync {
    async fn before_model(&self, req: LlmRequest, ctx: &HookContext) -> LlmRequest;
    async fn after_model(&self, res: AssistantResult, ctx: &HookContext) -> AssistantResult;
}

pub trait GuardScannerPort: Send + Sync {
    fn scan_threats(&self, text: &str) -> Vec<String>;
    fn redact_secrets(&self, text: &str) -> String;
}

#[derive(Debug, Clone)]
pub struct RunTurnInput {
    pub tenant_id: String,
    pub agent: String,
    pub session_id: String,
    pub user_id: Option<String>,
    pub channel: Option<String>,
    pub conversation_id: Option<String>,
    pub is_group: bool,
    pub sender_name: Option<String>,
    pub account_owner_name: Option<String>,
    pub message_id: Option<String>,
    pub user_text: String,
    pub now: DateTime<Utc>,
    pub is_proactive: bool,
    pub case_turn_key: Option<String>,
    pub trusted: Option<TrustedContext>,
    pub env: PromptEnv,
    pub section_names: Vec<String>,
    pub loop_config: LoopConfig,
    pub allowed_tools: Option<Vec<String>>,
    pub turn_graph: Option<Arc<TurnGraphSpec>>,
    pub extra_instructions: Vec<String>,
}

#[async_trait]
pub trait TurnRunnerPort: Send + Sync {
    async fn run_turn(
        &self,
        input: RunTurnInput,
        observer: Option<Arc<dyn TurnObserver>>,
    ) -> anyhow::Result<TurnResult>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRuntimeSettings {
    pub timezone: String,
    pub failure_reply: String,
    pub variables: Map<String, Value>,
    pub persona: String,
    pub rules: String,
    pub memory_enabled: bool,
    pub memory_agent_chars: usize,
    pub memory_user_chars: usize,
    pub tools: Map<String, Value>,
    pub version: i32,
    pub cases_enabled: bool,
    pub proactive_per_person_per_day: i32,
    pub tokens_per_session_per_day: Option<i64>,
    pub tokens_per_day: Option<i64>,
    pub max_steps: usize,
    pub max_output_tokens: u32,
    pub max_turn_s: Option<f64>,
    pub max_turn_tokens: Option<i64>,
    pub stop_after_repeats: usize,
    pub error_streak_stop: usize,
    pub compact_at: f64,
    pub keep_recent_ratio: f64,
    pub max_parallel_tools: usize,
    pub max_tool_calls_per_step: usize,
}

#[async_trait]
pub trait RuntimeSettingsStore: Send + Sync {
    async fn load(&self, tenant_id: &str, agent: &str) -> anyhow::Result<AgentRuntimeSettings>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngressRow {
    pub id: i64,
    pub tenant_id: String,
    pub agent: String,
    pub channel: String,
    pub external_id: String,
    pub conversation_id: String,
    pub user_id: String,
    pub session_id: String,
    pub text: String,
    pub metadata: Value,
    pub status: String,
    pub attempts: i32,
    pub error_kind: Option<String>,
    pub reply: Option<Value>,
    pub received_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub delivery: Option<String>,
    pub delivery_attempts: i32,
    pub delivered_parts: i32,
    pub delivery_error: Option<String>,
    pub delivery_at: Option<DateTime<Utc>>,
    pub delivery_after: Option<DateTime<Utc>>,
}

#[async_trait]
pub trait IngressStorePort: Send + Sync {
    async fn current_epoch(
        &self,
        tenant_id: &str,
        agent: &str,
        channel: &str,
        conversation_id: &str,
    ) -> anyhow::Result<i32>;
    async fn reset_conversation(
        &self,
        tenant_id: &str,
        agent: &str,
        channel: &str,
        conversation_id: &str,
    ) -> anyhow::Result<i32>;
    async fn enqueue(
        &self,
        tenant_id: &str,
        agent: &str,
        session_id: &str,
        msg: &InboundMessage,
    ) -> anyhow::Result<Option<IngressRow>>;
    async fn claim_pending(
        &self,
        tenant_id: &str,
        agent: &str,
        session_id: &str,
    ) -> anyhow::Result<Vec<IngressRow>>;
    async fn mark_done(
        &self,
        ids: &[i64],
        reply: Option<&Value>,
        delivery: Option<&str>,
    ) -> anyhow::Result<()>;
    async fn mark_failed(&self, ids: &[i64], error_kind: &str) -> anyhow::Result<()>;
    async fn pending_deliveries(
        &self,
        tenant_id: &str,
        agent: &str,
    ) -> anyhow::Result<Vec<IngressRow>>;
    async fn update_delivery(
        &self,
        id: i64,
        delivery: &str,
        attempts: i32,
        parts: i32,
        error: Option<&str>,
        next_after: Option<DateTime<Utc>>,
    ) -> anyhow::Result<()>;
    async fn get(&self, id: i64) -> anyhow::Result<Option<IngressRow>>;
}

#[async_trait]
pub trait TokenUsagePort: Send + Sync {
    async fn used_since(
        &self,
        tenant_id: &str,
        session_id: &str,
        since: DateTime<Utc>,
    ) -> anyhow::Result<(i64, i64)>;
}

/// Trần token trong ngày đã hết (H6); model chưa được gọi.
#[derive(Debug, Error)]
#[error("Đã hết trần token trong ngày nên chưa gọi model ({0}). Chờ sang ngày mới hoặc nâng trần trong cài đặt agent.")]
pub struct TokenBudgetSpentError(pub String);

/// Cổng cho plugin gọi model ngoài lượt chat (H6): cùng trần, cùng sổ với lượt chat. `agent-server` cung cấp.
/// `session_id` lấy từ [`session_id_for`] với tên plugin ở chỗ tên agent, để không lẫn với phiên chat thật.
#[async_trait]
pub trait TokenMeter: Send + Sync {
    /// Gọi trước model. Hết trần: lỗi [`TokenBudgetSpentError`]; lỗi khác: không đọc được sổ, cũng không gọi model.
    async fn check(&self, session_id: &str) -> anyhow::Result<()>;
    /// Gọi sau model: một dòng sổ cho `calls` lần gọi. Ghi hỏng thì tự cảnh báo, không làm hỏng việc đã xong.
    async fn record(&self, session_id: &str, started_at: DateTime<Utc>, calls: i32, usage: Usage);
}

#[async_trait]
pub trait PluginDbMigrator: Send + Sync {
    async fn apply_plugin_migrations(
        &self,
        plugin_name: &str,
        prefix: &str,
        sql_files: &[(i32, String, String)],
    ) -> anyhow::Result<()>;
}
