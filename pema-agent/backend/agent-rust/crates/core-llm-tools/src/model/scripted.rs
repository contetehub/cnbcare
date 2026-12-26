//! Models that need no external provider: `ScriptedModel` replays fixed steps,
//! `EchoModel` echoes the latest user message.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use agent_proto::{
    AssistantResult, Block, LlmRequest, Message, ModelClient, ModelError, ModelErrorKind, Role,
    StopReason, StreamSink, Usage,
};
use async_trait::async_trait;
use serde_json::{Map, Value};

static CALL_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

pub fn reply(text: impl Into<String>, input_tokens: i64, output_tokens: i64) -> AssistantResult {
    let usage = Usage {
        input_tokens,
        output_tokens,
        ..Usage::default()
    };
    let message = Message::assistant(vec![Block::Text { text: text.into() }], Some(usage));
    AssistantResult {
        message,
        stop_reason: StopReason::End,
    }
}

pub fn tool_call(
    name: impl Into<String>,
    args: Option<Value>,
    call_id: Option<String>,
    raw_args: Option<String>,
) -> Block {
    let id = call_id.unwrap_or_else(|| {
        let n = CALL_ID_COUNTER.fetch_add(1, Ordering::Relaxed);
        format!("call_{n}")
    });
    Block::ToolUse {
        id,
        name: name.into(),
        args: args.unwrap_or_else(|| Value::Object(Map::new())),
        raw_args,
        provider_meta: Map::new(),
    }
}

pub fn calls(uses: Vec<Block>, text: &str) -> AssistantResult {
    let mut blocks = Vec::new();
    if !text.is_empty() {
        blocks.push(Block::Text {
            text: text.to_string(),
        });
    }
    blocks.extend(uses);
    AssistantResult {
        message: Message::assistant(blocks, Some(Usage::default())),
        stop_reason: StopReason::ToolUse,
    }
}

pub enum ScriptStep {
    Result(AssistantResult),
    Error(ModelError),
    Dynamic(Box<dyn Fn(&LlmRequest) -> Result<AssistantResult, ModelError> + Send + Sync>),
}

impl From<AssistantResult> for ScriptStep {
    fn from(value: AssistantResult) -> Self {
        Self::Result(value)
    }
}

impl From<ModelError> for ScriptStep {
    fn from(value: ModelError) -> Self {
        Self::Error(value)
    }
}

pub struct ScriptedModel {
    steps: Mutex<VecDeque<ScriptStep>>,
    requests: Mutex<Vec<LlmRequest>>,
}

impl ScriptedModel {
    pub fn new(steps: impl IntoIterator<Item = ScriptStep>) -> Self {
        Self {
            steps: Mutex::new(steps.into_iter().collect()),
            requests: Mutex::new(Vec::new()),
        }
    }

    pub fn requests(&self) -> Vec<LlmRequest> {
        self.requests
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }
}

#[async_trait]
impl ModelClient for ScriptedModel {
    async fn complete(
        &self,
        request: &LlmRequest,
        sink: Option<&dyn StreamSink>,
    ) -> Result<AssistantResult, ModelError> {
        if let Ok(mut reqs) = self.requests.lock() {
            reqs.push(request.clone());
        }
        let step = {
            let mut guard = self
                .steps
                .lock()
                .map_err(|_| ModelError::new(ModelErrorKind::Unknown, "ScriptedModel lock poisoned"))?;
            guard.pop_front()
        };
        let Some(step) = step else {
            return Err(ModelError::new(
                ModelErrorKind::Unknown,
                "ScriptedModel has no step left for this request",
            ));
        };
        let result = match step {
            ScriptStep::Result(res) => Ok(res),
            ScriptStep::Error(err) => Err(err),
            ScriptStep::Dynamic(f) => f(request),
        }?;
        stream_result(&result, sink);
        Ok(result)
    }
}

#[derive(Debug, Default, Clone)]
pub struct EchoModel;

impl EchoModel {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl ModelClient for EchoModel {
    async fn complete(
        &self,
        request: &LlmRequest,
        sink: Option<&dyn StreamSink>,
    ) -> Result<AssistantResult, ModelError> {
        let last_user = request.messages.iter().rev().find(|m| m.role == Role::User);
        // Only the first block: the context block, when present, is appended after the user's own words.
        let first_text = last_user
            .and_then(|m| m.blocks.first())
            .and_then(|b| match b {
                Block::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .unwrap_or("");
        let result = reply(format!("(echo) {first_text}"), 0, 0);
        stream_result(&result, sink);
        Ok(result)
    }
}

fn stream_result(result: &AssistantResult, sink: Option<&dyn StreamSink>) {
    if let Some(sink) = sink {
        let text = result.message.text();
        if !text.is_empty() {
            sink.text(&text);
        }
    }
}
