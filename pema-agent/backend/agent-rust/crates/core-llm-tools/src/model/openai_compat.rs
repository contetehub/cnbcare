//! Adapter for any endpoint speaking the OpenAI Chat Completions API
//! (OpenAI, DeepSeek, OpenRouter, LiteLLM, vLLM, Ollama...).
//!
//! Always streams SSE with `stream_options: {"include_usage": true}` and respects
//! `HTTP_PROXY`/`HTTPS_PROXY`/`NO_PROXY` via `reqwest`'s default egress proxy handling.
//!
//! DeepSeek returns chain-of-thought deltas in `reasoning_content`, stored as
//! `Block::Thinking { provider: Some("deepseek"), .. }` and sent back on assistant
//! messages (always present when `tool_calls` are sent so DeepSeek never returns 400).

use std::collections::BTreeMap;
use std::time::Duration;

use agent_proto::{
    AssistantResult, Block, LlmRequest, Message, ModelClient, ModelError, ModelErrorKind,
    ModelSettings, OpenAIDialect, Role, StopReason, StreamSink, Usage,
};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use url::Url;

use crate::model::errors::{classify_openai_error, classify_openai_reqwest_error};
use crate::model::reasoning::openai_reasoning;
use crate::model::sse::{SseEvent, SseReader, SseStreamError};

pub const DEEPSEEK: &str = "deepseek";
pub const OPENAI: &str = "openai";
pub const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com/v1";

#[derive(Debug, Clone)]
pub struct OpenAICompatConfig {
    pub model: String,
    pub api_key: String,
    pub base_url: Option<String>,
    /// Longest wait for response headers or the next SSE chunk; a stalled stream fails as `Transient`.
    pub timeout_s: f64,
    pub connect_timeout_s: f64,
    /// `None` auto-detects `Deepseek` for `deepseek.com` hosts, `Openai` otherwise.
    pub dialect: Option<OpenAIDialect>,
}

impl OpenAICompatConfig {
    pub fn new(model: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            api_key: api_key.into(),
            base_url: None,
            timeout_s: 120.0,
            connect_timeout_s: 10.0,
            dialect: None,
        }
    }

    pub fn from_settings(settings: &ModelSettings) -> Self {
        Self {
            model: settings.model.clone(),
            api_key: settings.api_key.clone(),
            base_url: settings.base_url.clone(),
            timeout_s: if settings.timeout_s > 0.0 {
                settings.timeout_s
            } else {
                120.0
            },
            connect_timeout_s: 10.0,
            dialect: settings.dialect,
        }
    }

    pub fn resolved_dialect(&self) -> OpenAIDialect {
        if let Some(d) = self.dialect {
            return d;
        }
        let host = self
            .base_url
            .as_deref()
            .and_then(|raw| Url::parse(raw).ok())
            .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
            .unwrap_or_default();
        if host == "deepseek.com" || host.ends_with(".deepseek.com") {
            OpenAIDialect::Deepseek
        } else {
            OpenAIDialect::Openai
        }
    }

    pub fn endpoint_url(&self) -> String {
        let base = self
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_OPENAI_BASE_URL)
            .trim_end_matches('/');
        if base.ends_with("/chat/completions") {
            base.to_string()
        } else {
            format!("{base}/chat/completions")
        }
    }
}

pub struct OpenAICompatModel {
    config: OpenAICompatConfig,
    dialect: OpenAIDialect,
    client: reqwest::Client,
}

impl OpenAICompatModel {
    pub fn new(config: OpenAICompatConfig) -> Result<Self, ModelError> {
        if config.model.trim().is_empty() {
            return Err(ModelError::config("model", "No model is configured."));
        }
        if config.api_key.trim().is_empty() {
            return Err(ModelError::config(
                "api_key",
                "No API key is configured for the model.",
            ));
        }
        let dialect = config.resolved_dialect();
        // Default reqwest client automatically honours HTTP_PROXY / HTTPS_PROXY / NO_PROXY.
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs_f64(config.connect_timeout_s.max(0.1)))
            .build()
            .map_err(|err| {
                ModelError::config("http_client", format!("Failed to build HTTP client: {err}"))
            })?;
        Ok(Self {
            config,
            dialect,
            client,
        })
    }

    pub fn with_client(config: OpenAICompatConfig, client: reqwest::Client) -> Result<Self, ModelError> {
        if config.model.trim().is_empty() {
            return Err(ModelError::config("model", "No model is configured."));
        }
        if config.api_key.trim().is_empty() {
            return Err(ModelError::config(
                "api_key",
                "No API key is configured for the model.",
            ));
        }
        let dialect = config.resolved_dialect();
        Ok(Self {
            config,
            dialect,
            client,
        })
    }

    pub fn dialect(&self) -> OpenAIDialect {
        self.dialect
    }

    pub fn build_payload(&self, request: &LlmRequest) -> Value {
        let reasoning = openai_reasoning(request.reasoning, self.dialect);
        let tools = to_openai_tools(request);
        let mut body = Map::new();
        body.insert("model".to_string(), json!(self.config.model));
        body.insert(
            "messages".to_string(),
            Value::Array(to_openai_messages(request, self.dialect)),
        );
        body.insert("max_tokens".to_string(), json!(request.max_output_tokens));
        body.insert("stream".to_string(), json!(true));
        body.insert(
            "stream_options".to_string(),
            json!({ "include_usage": true }),
        );
        if !tools.is_empty() {
            body.insert("tools".to_string(), Value::Array(tools));
        }
        if let Some(effort) = reasoning.effort {
            body.insert("reasoning_effort".to_string(), json!(effort));
        }
        if let Some(extra) = reasoning.extra_body {
            for (k, v) in extra {
                body.insert(k, v);
            }
        }
        Value::Object(body)
    }
}

#[async_trait]
impl ModelClient for OpenAICompatModel {
    async fn complete(
        &self,
        request: &LlmRequest,
        sink: Option<&dyn StreamSink>,
    ) -> Result<AssistantResult, ModelError> {
        let url = self.config.endpoint_url();
        let payload = self.build_payload(request);
        let timeout = Duration::from_secs_f64(self.config.timeout_s.max(0.1));

        let send_fut = self
            .client
            .post(&url)
            .bearer_auth(&self.config.api_key)
            .header(reqwest::header::ACCEPT, "text/event-stream")
            .json(&payload)
            .send();

        let response = match tokio::time::timeout(timeout, send_fut).await {
            Ok(Ok(resp)) => resp,
            Ok(Err(err)) => return Err(classify_openai_reqwest_error(&err)),
            Err(_) => {
                return Err(ModelError::new(
                    ModelErrorKind::Transient,
                    format!("OpenAI request timed out after {}s", self.config.timeout_s),
                ));
            }
        };

        let status = response.status();
        if !status.is_success() {
            let retry_after = response
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .map(ToString::to_string);
            let body = match tokio::time::timeout(timeout, response.text()).await {
                Ok(Ok(text)) => text,
                Ok(Err(err)) => err.to_string(),
                Err(_) => "timed out reading error body".to_string(),
            };
            return Err(classify_openai_error(
                Some(status.as_u16()),
                &body,
                retry_after.as_deref(),
            ));
        }

        let provider_name = match self.dialect {
            OpenAIDialect::Deepseek => DEEPSEEK,
            OpenAIDialect::Openai => OPENAI,
        };

        let mut reader = SseReader::new(response.bytes_stream(), timeout);
        let mut assembler = OpenAIStreamAssembler::new(Some(provider_name));

        loop {
            match reader.next_event().await {
                Ok(Some(event)) => {
                    if !assembler.push_event(&event, sink)? {
                        break;
                    }
                }
                Ok(None) => break,
                Err(SseStreamError::Timeout) => {
                    return Err(ModelError::new(
                        ModelErrorKind::Transient,
                        format!("OpenAI stream stalled for {}s", self.config.timeout_s),
                    ));
                }
                Err(SseStreamError::Transport(err)) => {
                    return Err(classify_openai_reqwest_error(&err));
                }
            }
        }

        assembler.finish()
    }
}

pub fn to_openai_messages(request: &LlmRequest, dialect: OpenAIDialect) -> Vec<Value> {
    let mut out = Vec::new();
    if !request.system.is_empty() {
        out.push(json!({
            "role": "system",
            "content": request.system,
        }));
    }
    for message in &request.messages {
        match message.role {
            Role::User => {
                out.push(json!({
                    "role": "user",
                    "content": message.text(),
                }));
            }
            Role::Assistant => {
                out.push(assistant_param(message, dialect));
            }
            Role::Tool => {
                out.extend(tool_params(message));
            }
        }
    }
    out
}

fn assistant_param(message: &Message, dialect: OpenAIDialect) -> Value {
    let text = message.text();
    let content = if text.is_empty() {
        Value::Null
    } else {
        Value::String(text)
    };
    let mut param = Map::new();
    param.insert("role".to_string(), json!("assistant"));
    param.insert("content".to_string(), content);

    let tool_calls: Vec<Value> = message
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::ToolUse {
                id,
                name,
                args,
                raw_args,
                ..
            } => Some(tool_call_param(id, name, args, raw_args.as_deref())),
            _ => None,
        })
        .collect();
    let has_tool_calls = !tool_calls.is_empty();
    if has_tool_calls {
        param.insert("tool_calls".to_string(), Value::Array(tool_calls));
    }

    // DeepSeek requires `reasoning_content` on assistant turns (especially with tool_calls).
    let reasoning: String = message
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Thinking { text, provider, .. }
                if provider.as_deref() == Some(DEEPSEEK) =>
            {
                Some(text.as_str())
            }
            _ => None,
        })
        .collect();
    if dialect == OpenAIDialect::Deepseek {
        if !reasoning.is_empty() {
            param.insert("reasoning_content".to_string(), Value::String(reasoning));
        } else if has_tool_calls {
            param.insert("reasoning_content".to_string(), Value::String(String::new()));
        }
    }

    Value::Object(param)
}

fn tool_call_param(id: &str, name: &str, args: &Value, raw_args: Option<&str>) -> Value {
    let arguments = match raw_args {
        Some(raw) => raw.to_string(),
        None => serde_json::to_string(args).unwrap_or_else(|_| "{}".to_string()),
    };
    json!({
        "id": id,
        "type": "function",
        "function": {
            "name": name,
            "arguments": arguments,
        }
    })
}

fn tool_params(message: &Message) -> Vec<Value> {
    message
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::ToolResult {
                tool_use_id,
                content,
                ..
            } => Some(json!({
                "role": "tool",
                "tool_call_id": tool_use_id,
                "content": content,
            })),
            _ => None,
        })
        .collect()
}

pub fn to_openai_tools(request: &LlmRequest) -> Vec<Value> {
    request
        .tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters,
                }
            })
        })
        .collect()
}

#[derive(Default)]
struct PartialCall {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Debug, Deserialize)]
struct ChatCompletionChunk {
    #[serde(default)]
    choices: Vec<ChunkChoice>,
    #[serde(default)]
    usage: Option<RawUsage>,
    #[serde(default)]
    error: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct ChunkChoice {
    #[serde(default)]
    delta: ChunkDelta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ChunkDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<ChunkToolCall>>,
}

#[derive(Debug, Deserialize)]
struct ChunkToolCall {
    #[serde(default)]
    index: usize,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<ChunkFunction>,
}

#[derive(Debug, Deserialize)]
struct ChunkFunction {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawUsage {
    #[serde(default)]
    prompt_tokens: i64,
    #[serde(default)]
    completion_tokens: i64,
    #[serde(default)]
    prompt_tokens_details: Option<PromptTokensDetails>,
    #[serde(default)]
    completion_tokens_details: Option<CompletionTokensDetails>,
    /// DeepSeek reports cache hits in this top-level field.
    #[serde(default)]
    prompt_cache_hit_tokens: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct PromptTokensDetails {
    #[serde(default)]
    cached_tokens: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct CompletionTokensDetails {
    #[serde(default)]
    reasoning_tokens: Option<i64>,
}

pub struct OpenAIStreamAssembler {
    text: String,
    reasoning: String,
    partial_calls: BTreeMap<usize, PartialCall>,
    finish_reason: Option<String>,
    usage: Usage,
    reasoning_provider: Option<String>,
}

impl OpenAIStreamAssembler {
    pub fn new(reasoning_provider: Option<&str>) -> Self {
        Self {
            text: String::new(),
            reasoning: String::new(),
            partial_calls: BTreeMap::new(),
            finish_reason: None,
            usage: Usage::default(),
            reasoning_provider: reasoning_provider.map(ToString::to_string),
        }
    }

    /// Processes one SSE event. Returns `Ok(false)` when `[DONE]` is received.
    pub fn push_event(
        &mut self,
        event: &SseEvent,
        sink: Option<&dyn StreamSink>,
    ) -> Result<bool, ModelError> {
        let data = event.data.trim();
        if data.is_empty() {
            return Ok(true);
        }
        if data == "[DONE]" {
            return Ok(false);
        }
        let chunk: ChatCompletionChunk = match serde_json::from_str(data) {
            Ok(c) => c,
            Err(err) => {
                tracing::debug!(error = %err, raw = data, "ignoring unparseable OpenAI SSE chunk");
                return Ok(true);
            }
        };
        if let Some(err_val) = chunk.error {
            if chunk.choices.is_empty() {
                let raw_err = serde_json::to_string(&json!({ "error": err_val }))
                    .unwrap_or_else(|_| err_val.to_string());
                return Err(classify_openai_error(None, &raw_err, None));
            }
        }
        if let Some(raw_usage) = chunk.usage {
            self.usage = parse_usage(&raw_usage);
        }
        for choice in chunk.choices {
            if let Some(reasoning) = choice.delta.reasoning_content {
                if !reasoning.is_empty() {
                    if let Some(sink) = sink {
                        sink.thinking(&reasoning);
                    }
                    self.reasoning.push_str(&reasoning);
                }
            }
            if let Some(content) = choice.delta.content {
                if !content.is_empty() {
                    if let Some(sink) = sink {
                        sink.text(&content);
                    }
                    self.text.push_str(&content);
                }
            }
            if let Some(tool_calls) = choice.delta.tool_calls {
                for part in tool_calls {
                    let entry = self.partial_calls.entry(part.index).or_default();
                    if let Some(id) = part.id {
                        if !id.is_empty() && entry.id.is_empty() {
                            entry.id = id;
                        }
                    }
                    if let Some(func) = part.function {
                        // Some gateways repeat the tool name in every chunk; keep the first one.
                        if let Some(name) = func.name {
                            if !name.is_empty() && entry.name.is_empty() {
                                entry.name = name;
                            }
                        }
                        if let Some(args) = func.arguments {
                            if !args.is_empty() {
                                entry.arguments.push_str(&args);
                            }
                        }
                    }
                }
            }
            if let Some(reason) = choice.finish_reason {
                if !reason.is_empty() {
                    self.finish_reason = Some(reason);
                }
            }
        }
        Ok(true)
    }

    pub fn finish(self) -> Result<AssistantResult, ModelError> {
        let mut blocks = Vec::new();
        if !self.reasoning.is_empty() {
            blocks.push(Block::Thinking {
                text: self.reasoning,
                signature: None,
                provider: self.reasoning_provider,
                redacted_data: None,
            });
        }
        let has_text = !self.text.is_empty();
        if has_text {
            blocks.push(Block::Text { text: self.text });
        }
        let has_tools = !self.partial_calls.is_empty();
        for (index, call) in self.partial_calls {
            blocks.push(tool_use_block(index, call));
        }
        if !has_text && !has_tools {
            return Err(ModelError::new(
                ModelErrorKind::EmptyResponse,
                "The model returned neither text nor a tool call.",
            ));
        }
        let stop_reason = if has_tools {
            StopReason::ToolUse
        } else {
            match self.finish_reason.as_deref() {
                Some("stop") => StopReason::End,
                Some("tool_calls" | "function_call") => StopReason::ToolUse,
                Some("length") => StopReason::MaxTokens,
                _ => StopReason::Other,
            }
        };
        let message = Message::assistant(blocks, Some(self.usage));
        Ok(AssistantResult {
            message,
            stop_reason,
        })
    }
}

fn parse_usage(raw: &RawUsage) -> Usage {
    let cached = raw
        .prompt_tokens_details
        .as_ref()
        .and_then(|d| d.cached_tokens)
        .or(raw.prompt_cache_hit_tokens)
        .unwrap_or(0);
    let reasoning = raw
        .completion_tokens_details
        .as_ref()
        .and_then(|d| d.reasoning_tokens)
        .unwrap_or(0);
    Usage {
        input_tokens: raw.prompt_tokens,
        output_tokens: raw.completion_tokens,
        cache_read_tokens: cached,
        cache_write_tokens: 0,
        reasoning_tokens: reasoning,
    }
}

fn tool_use_block(index: usize, call: PartialCall) -> Block {
    let call_id = if call.id.is_empty() {
        format!("call_{index}")
    } else {
        call.id
    };
    if call.arguments.trim().is_empty() {
        return Block::ToolUse {
            id: call_id,
            name: call.name,
            args: Value::Object(Map::new()),
            raw_args: None,
            provider_meta: Map::new(),
        };
    }
    match serde_json::from_str::<Value>(&call.arguments) {
        Ok(val @ Value::Object(_)) => Block::ToolUse {
            id: call_id,
            name: call.name,
            args: val,
            raw_args: None,
            provider_meta: Map::new(),
        },
        _ => Block::ToolUse {
            id: call_id,
            name: call.name,
            args: Value::Object(Map::new()),
            raw_args: Some(call.arguments),
            provider_meta: Map::new(),
        },
    }
}
