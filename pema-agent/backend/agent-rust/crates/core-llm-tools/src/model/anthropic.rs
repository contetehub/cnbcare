//! Adapter for the Anthropic Messages API using `reqwest` SSE streaming.
//!
//! System prompt, tool list and latest message carry ephemeral cache breakpoints.
//! Tool results travel inside user messages (merged with adjacent user messages).
//! Thinking blocks (with `signature` or `redacted_data`) are preserved and sent back
//! only when Anthropic produced them.

use std::collections::BTreeMap;
use std::time::Duration;

use agent_proto::{
    AssistantResult, Block, LlmRequest, Message, ModelClient, ModelError, ModelErrorKind,
    ModelSettings, Role, StopReason, StreamSink, Usage,
};
use async_trait::async_trait;
use serde_json::{json, Map, Value};

use crate::model::errors::{classify_anthropic_error, classify_anthropic_reqwest_error};
use crate::model::reasoning::anthropic_reasoning;
use crate::model::sse::{SseEvent, SseReader, SseStreamError};

pub const ANTHROPIC: &str = "anthropic";
pub const EMPTY_REPLY: &str = "(no reply)";
pub const DEFAULT_ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com";
pub const DEFAULT_ANTHROPIC_VERSION: &str = "2023-06-01";

#[derive(Debug, Clone)]
pub struct AnthropicConfig {
    pub model: String,
    pub api_key: String,
    pub base_url: Option<String>,
    /// Longest wait for headers or the next SSE chunk; a stalled stream fails as `Transient`.
    pub timeout_s: f64,
    pub connect_timeout_s: f64,
    pub anthropic_version: String,
}

impl AnthropicConfig {
    pub fn new(model: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            api_key: api_key.into(),
            base_url: None,
            timeout_s: 120.0,
            connect_timeout_s: 10.0,
            anthropic_version: DEFAULT_ANTHROPIC_VERSION.to_string(),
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
            anthropic_version: DEFAULT_ANTHROPIC_VERSION.to_string(),
        }
    }

    pub fn endpoint_url(&self) -> String {
        let base = self
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_ANTHROPIC_BASE_URL)
            .trim_end_matches('/');
        if base.ends_with("/v1/messages") || base.ends_with("/messages") {
            base.to_string()
        } else if base.ends_with("/v1") {
            format!("{base}/messages")
        } else {
            format!("{base}/v1/messages")
        }
    }
}

pub struct AnthropicModel {
    config: AnthropicConfig,
    client: reqwest::Client,
}

impl AnthropicModel {
    pub fn new(config: AnthropicConfig) -> Result<Self, ModelError> {
        if config.model.trim().is_empty() {
            return Err(ModelError::config("model", "No model is configured."));
        }
        if config.api_key.trim().is_empty() {
            return Err(ModelError::config(
                "api_key",
                "No API key is configured for the model.",
            ));
        }
        // Respects HTTP_PROXY / HTTPS_PROXY / NO_PROXY by default.
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs_f64(config.connect_timeout_s.max(0.1)))
            .build()
            .map_err(|err| {
                ModelError::config("http_client", format!("Failed to build HTTP client: {err}"))
            })?;
        Ok(Self { config, client })
    }

    pub fn with_client(config: AnthropicConfig, client: reqwest::Client) -> Result<Self, ModelError> {
        if config.model.trim().is_empty() {
            return Err(ModelError::config("model", "No model is configured."));
        }
        if config.api_key.trim().is_empty() {
            return Err(ModelError::config(
                "api_key",
                "No API key is configured for the model.",
            ));
        }
        Ok(Self { config, client })
    }

    pub fn build_payload(&self, request: &LlmRequest) -> Value {
        let reasoning = anthropic_reasoning(request.reasoning);
        let system = to_anthropic_system(request);
        let tools = to_anthropic_tools(request);
        let messages = to_anthropic_messages(&request.messages);

        let mut body = Map::new();
        body.insert("model".to_string(), json!(self.config.model));
        body.insert("max_tokens".to_string(), json!(request.max_output_tokens));
        body.insert("messages".to_string(), Value::Array(messages));
        body.insert("stream".to_string(), json!(true));
        if !system.is_empty() {
            body.insert("system".to_string(), Value::Array(system));
        }
        if !tools.is_empty() {
            body.insert("tools".to_string(), Value::Array(tools));
        }
        if let Some(thinking_kind) = reasoning.thinking {
            body.insert("thinking".to_string(), json!({ "type": thinking_kind }));
        }
        if let Some(effort) = reasoning.effort {
            body.insert("output_config".to_string(), json!({ "effort": effort }));
        }
        Value::Object(body)
    }
}

#[async_trait]
impl ModelClient for AnthropicModel {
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
            .header("x-api-key", &self.config.api_key)
            .header("anthropic-version", &self.config.anthropic_version)
            .header(reqwest::header::ACCEPT, "text/event-stream")
            .json(&payload)
            .send();

        let response = match tokio::time::timeout(timeout, send_fut).await {
            Ok(Ok(resp)) => resp,
            Ok(Err(err)) => return Err(classify_anthropic_reqwest_error(&err)),
            Err(_) => {
                return Err(ModelError::new(
                    ModelErrorKind::Transient,
                    format!(
                        "Anthropic request timed out after {}s",
                        self.config.timeout_s
                    ),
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
            return Err(classify_anthropic_error(
                Some(status.as_u16()),
                &body,
                retry_after.as_deref(),
            ));
        }

        let mut reader = SseReader::new(response.bytes_stream(), timeout);
        let mut assembler = AnthropicStreamAssembler::new();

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
                        format!("Anthropic stream stalled for {}s", self.config.timeout_s),
                    ));
                }
                Err(SseStreamError::Transport(err)) => {
                    return Err(classify_anthropic_reqwest_error(&err));
                }
            }
        }

        assembler.finish()
    }
}

pub fn to_anthropic_system(request: &LlmRequest) -> Vec<Value> {
    if request.system.is_empty() {
        return Vec::new();
    }
    vec![json!({
        "type": "text",
        "text": request.system,
        "cache_control": { "type": "ephemeral" },
    })]
}

pub fn to_anthropic_tools(request: &LlmRequest) -> Vec<Value> {
    let mut tools: Vec<Value> = request
        .tools
        .iter()
        .map(|t| {
            json!({
                "name": t.name,
                "description": t.description,
                "input_schema": t.parameters,
            })
        })
        .collect();
    if let Some(last) = tools.last_mut().and_then(Value::as_object_mut) {
        last.insert("cache_control".to_string(), json!({ "type": "ephemeral" }));
    }
    tools
}

/// Tool results become user content; consecutive same-role messages are merged into one.
pub fn to_anthropic_messages(messages: &[Message]) -> Vec<Value> {
    let mut grouped: Vec<(&'static str, Vec<Value>)> = Vec::new();
    for message in messages {
        let role = match message.role {
            Role::Assistant => "assistant",
            Role::User | Role::Tool => "user",
        };
        let content = if role == "assistant" {
            assistant_content(message)
        } else {
            user_content(message)
        };
        if let Some((last_role, last_content)) = grouped.last_mut() {
            if *last_role == role {
                last_content.extend(content);
                continue;
            }
        }
        grouped.push((role, content));
    }

    for (_, content) in &mut grouped {
        if content.is_empty() {
            content.push(json!({ "type": "text", "text": EMPTY_REPLY }));
        }
    }

    if let Some((_, last_content)) = grouped.last_mut() {
        if let Some(last_block) = last_content.last_mut().and_then(Value::as_object_mut) {
            last_block.insert("cache_control".to_string(), json!({ "type": "ephemeral" }));
        }
    }

    grouped
        .into_iter()
        .map(|(role, content)| {
            json!({
                "role": role,
                "content": content,
            })
        })
        .collect()
}

fn user_content(message: &Message) -> Vec<Value> {
    let mut content = Vec::new();
    for block in &message.blocks {
        match block {
            Block::ToolResult {
                tool_use_id,
                content: text,
                is_error,
                ..
            } => {
                content.push(json!({
                    "type": "tool_result",
                    "tool_use_id": tool_use_id,
                    "content": text,
                    "is_error": is_error,
                }));
            }
            Block::Text { text } if !text.trim().is_empty() => {
                content.push(json!({ "type": "text", "text": text }));
            }
            _ => {}
        }
    }
    content
}

fn assistant_content(message: &Message) -> Vec<Value> {
    let mut content = Vec::new();
    for block in &message.blocks {
        match block {
            Block::Thinking {
                text,
                signature,
                provider,
                redacted_data,
            } if provider.as_deref() == Some(ANTHROPIC) => {
                if let Some(data) = redacted_data {
                    content.push(json!({
                        "type": "redacted_thinking",
                        "data": data,
                    }));
                } else if let Some(sig) = signature.as_deref().filter(|s| !s.is_empty()) {
                    content.push(json!({
                        "type": "thinking",
                        "thinking": text,
                        "signature": sig,
                    }));
                }
            }
            Block::Text { text } if !text.trim().is_empty() => {
                content.push(json!({ "type": "text", "text": text }));
            }
            Block::ToolUse { id, name, args, .. } => {
                content.push(json!({
                    "type": "tool_use",
                    "id": id,
                    "name": name,
                    "input": args,
                }));
            }
            _ => {}
        }
    }
    content
}

enum PartialBlock {
    Text(String),
    Thinking {
        text: String,
        signature: String,
    },
    RedactedThinking {
        data: String,
    },
    ToolUse {
        id: String,
        name: String,
        input_json: String,
        initial_input: Option<Value>,
    },
}

pub struct AnthropicStreamAssembler {
    blocks: BTreeMap<usize, PartialBlock>,
    raw_input_tokens: i64,
    output_tokens: i64,
    cache_read_tokens: i64,
    cache_write_tokens: i64,
    thinking_tokens: i64,
    stop_reason: Option<String>,
}

impl Default for AnthropicStreamAssembler {
    fn default() -> Self {
        Self::new()
    }
}

impl AnthropicStreamAssembler {
    pub fn new() -> Self {
        Self {
            blocks: BTreeMap::new(),
            raw_input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            thinking_tokens: 0,
            stop_reason: None,
        }
    }

    /// Processes one SSE event. Returns `Ok(false)` when `message_stop` is received.
    pub fn push_event(
        &mut self,
        event: &SseEvent,
        sink: Option<&dyn StreamSink>,
    ) -> Result<bool, ModelError> {
        let data = event.data.trim();
        if data.is_empty() {
            return Ok(true);
        }
        let payload: Value = match serde_json::from_str(data) {
            Ok(v) => v,
            Err(err) => {
                tracing::debug!(error = %err, raw = data, "ignoring unparseable Anthropic SSE event");
                return Ok(true);
            }
        };
        let event_type = payload
            .get("type")
            .and_then(Value::as_str)
            .or(event.event.as_deref())
            .unwrap_or("");

        match event_type {
            "message_start" => {
                if let Some(usage) = payload.get("message").and_then(|m| m.get("usage")) {
                    self.merge_usage(usage);
                }
            }
            "content_block_start" => {
                let index = payload
                    .get("index")
                    .and_then(Value::as_u64)
                    .unwrap_or(self.blocks.len() as u64) as usize;
                if let Some(cb) = payload.get("content_block").and_then(Value::as_object) {
                    let cb_type = cb.get("type").and_then(Value::as_str).unwrap_or("");
                    match cb_type {
                        "text" => {
                            let initial = cb
                                .get("text")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            if !initial.is_empty() {
                                if let Some(sink) = sink {
                                    sink.text(&initial);
                                }
                            }
                            self.blocks.insert(index, PartialBlock::Text(initial));
                        }
                        "thinking" => {
                            let initial = cb
                                .get("thinking")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let signature = cb
                                .get("signature")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            if !initial.is_empty() {
                                if let Some(sink) = sink {
                                    sink.thinking(&initial);
                                }
                            }
                            self.blocks.insert(
                                index,
                                PartialBlock::Thinking {
                                    text: initial,
                                    signature,
                                },
                            );
                        }
                        "redacted_thinking" => {
                            let data_str = cb
                                .get("data")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            self.blocks
                                .insert(index, PartialBlock::RedactedThinking { data: data_str });
                        }
                        "tool_use" => {
                            let id = cb
                                .get("id")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let name = cb
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let initial_input = cb.get("input").and_then(|v| {
                                if v.as_object().is_some_and(|m| !m.is_empty()) {
                                    Some(v.clone())
                                } else {
                                    None
                                }
                            });
                            self.blocks.insert(
                                index,
                                PartialBlock::ToolUse {
                                    id,
                                    name,
                                    input_json: String::new(),
                                    initial_input,
                                },
                            );
                        }
                        _ => {}
                    }
                }
            }
            "content_block_delta" => {
                let index = payload.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(delta) = payload.get("delta").and_then(Value::as_object) {
                    let delta_type = delta.get("type").and_then(Value::as_str).unwrap_or("");
                    match delta_type {
                        "text_delta" => {
                            if let Some(chunk) = delta.get("text").and_then(Value::as_str) {
                                if !chunk.is_empty() {
                                    if let Some(sink) = sink {
                                        sink.text(chunk);
                                    }
                                    match self.blocks.get_mut(&index) {
                                        Some(PartialBlock::Text(buf)) => buf.push_str(chunk),
                                        None => {
                                            self.blocks
                                                .insert(index, PartialBlock::Text(chunk.to_string()));
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                        "thinking_delta" => {
                            if let Some(chunk) = delta.get("thinking").and_then(Value::as_str) {
                                if !chunk.is_empty() {
                                    if let Some(sink) = sink {
                                        sink.thinking(chunk);
                                    }
                                    match self.blocks.get_mut(&index) {
                                        Some(PartialBlock::Thinking { text, .. }) => {
                                            text.push_str(chunk)
                                        }
                                        None => {
                                            self.blocks.insert(
                                                index,
                                                PartialBlock::Thinking {
                                                    text: chunk.to_string(),
                                                    signature: String::new(),
                                                },
                                            );
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                        "signature_delta" => {
                            if let Some(sig) = delta.get("signature").and_then(Value::as_str) {
                                if let Some(PartialBlock::Thinking { signature, .. }) =
                                    self.blocks.get_mut(&index)
                                {
                                    signature.push_str(sig);
                                }
                            }
                        }
                        "input_json_delta" => {
                            if let Some(part) = delta.get("partial_json").and_then(Value::as_str) {
                                if let Some(PartialBlock::ToolUse { input_json, .. }) =
                                    self.blocks.get_mut(&index)
                                {
                                    input_json.push_str(part);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            "message_delta" => {
                if let Some(sr) = payload
                    .get("delta")
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(Value::as_str)
                {
                    if !sr.is_empty() {
                        self.stop_reason = Some(sr.to_string());
                    }
                }
                if let Some(usage) = payload.get("usage") {
                    self.merge_usage(usage);
                }
            }
            "message_stop" => {
                return Ok(false);
            }
            "error" => {
                return Err(classify_anthropic_error(None, data, None));
            }
            _ => {}
        }

        Ok(true)
    }

    fn merge_usage(&mut self, usage: &Value) {
        if let Some(v) = usage.get("input_tokens").and_then(Value::as_i64) {
            self.raw_input_tokens = v;
        }
        if let Some(v) = usage.get("output_tokens").and_then(Value::as_i64) {
            self.output_tokens = v;
        }
        if let Some(v) = usage.get("cache_read_input_tokens").and_then(Value::as_i64) {
            self.cache_read_tokens = v;
        }
        if let Some(v) = usage
            .get("cache_creation_input_tokens")
            .and_then(Value::as_i64)
        {
            self.cache_write_tokens = v;
        }
        if let Some(v) = usage
            .get("output_tokens_details")
            .and_then(|d| d.get("thinking_tokens"))
            .and_then(Value::as_i64)
        {
            self.thinking_tokens = v;
        }
    }

    pub fn finish(self) -> Result<AssistantResult, ModelError> {
        let mut blocks = Vec::with_capacity(self.blocks.len());
        let mut has_tools = false;
        let mut has_non_empty_text = false;

        for (index, part) in self.blocks {
            match part {
                PartialBlock::Text(text) => {
                    if !text.is_empty() {
                        has_non_empty_text = true;
                    }
                    blocks.push(Block::Text { text });
                }
                PartialBlock::Thinking { text, signature } => {
                    blocks.push(Block::Thinking {
                        text,
                        signature: if signature.is_empty() {
                            None
                        } else {
                            Some(signature)
                        },
                        provider: Some(ANTHROPIC.to_string()),
                        redacted_data: None,
                    });
                }
                PartialBlock::RedactedThinking { data } => {
                    blocks.push(Block::Thinking {
                        text: String::new(),
                        signature: None,
                        provider: Some(ANTHROPIC.to_string()),
                        redacted_data: Some(data),
                    });
                }
                PartialBlock::ToolUse {
                    id,
                    name,
                    input_json,
                    initial_input,
                } => {
                    has_tools = true;
                    let call_id = if id.is_empty() {
                        format!("toolu_{index}")
                    } else {
                        id
                    };
                    let (args, raw_args) = if !input_json.trim().is_empty() {
                        match serde_json::from_str::<Value>(&input_json) {
                            Ok(val @ Value::Object(_)) => (val, None),
                            _ => (Value::Object(Map::new()), Some(input_json)),
                        }
                    } else if let Some(init) = initial_input {
                        (init, None)
                    } else {
                        (Value::Object(Map::new()), None)
                    };
                    blocks.push(Block::ToolUse {
                        id: call_id,
                        name,
                        args,
                        raw_args,
                        provider_meta: Map::new(),
                    });
                }
            }
        }

        if !has_tools && !has_non_empty_text {
            return Err(ModelError::new(
                ModelErrorKind::EmptyResponse,
                "The model returned neither text nor a tool call.",
            ));
        }

        let stop_reason = if has_tools {
            StopReason::ToolUse
        } else {
            match self.stop_reason.as_deref() {
                Some("end_turn") => StopReason::End,
                Some("tool_use") => StopReason::ToolUse,
                Some("max_tokens") => StopReason::MaxTokens,
                _ => StopReason::Other,
            }
        };

        // Anthropic's input_tokens excludes cached tokens; add cache_read + cache_write for total.
        let usage = Usage {
            input_tokens: self.raw_input_tokens + self.cache_read_tokens + self.cache_write_tokens,
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
            reasoning_tokens: self.thinking_tokens,
        };

        let message = Message::assistant(blocks, Some(usage));
        Ok(AssistantResult {
            message,
            stop_reason,
        })
    }
}
