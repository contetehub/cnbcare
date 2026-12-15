//! Character-based token estimation for context budgeting and compaction triggers.

use std::borrow::Cow;

use agent_proto::{Block, LlmRequest, Message, ToolSchema};
use thiserror::Error;

/// Default characters-per-token heuristic (~4 chars/token).
pub const DEFAULT_CHARS_PER_TOKEN: f64 = 4.0;

/// Role and framing tokens a provider adds to every message.
pub const MESSAGE_OVERHEAD_TOKENS: usize = 4;

#[derive(Debug, Clone, Error)]
#[error("{0}")]
pub struct EstimatorError(pub String);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TokenEstimator {
    pub chars_per_token: f64,
}

impl Default for TokenEstimator {
    fn default() -> Self {
        Self {
            chars_per_token: DEFAULT_CHARS_PER_TOKEN,
        }
    }
}

impl TokenEstimator {
    pub fn new(chars_per_token: f64) -> Result<Self, EstimatorError> {
        if !chars_per_token.is_finite() || chars_per_token <= 0.0 {
            return Err(EstimatorError(
                "chars_per_token must be a finite positive number".to_string(),
            ));
        }
        Ok(Self { chars_per_token })
    }

    pub fn text(&self, text: &str) -> usize {
        if text.is_empty() {
            return 0;
        }
        let chars = text.chars().count() as f64;
        (chars / self.chars_per_token).ceil() as usize
    }

    pub fn block(&self, block: &Block) -> usize {
        match block {
            Block::Text { text } | Block::Thinking { text, .. } => self.text(text),
            Block::ToolUse {
                name,
                args,
                raw_args,
                ..
            } => {
                let args_str: Cow<'_, str> = match raw_args {
                    Some(raw) => Cow::Borrowed(raw.as_str()),
                    None => Cow::Owned(serde_json::to_string(args).unwrap_or_default()),
                };
                self.text(&format!("{name} {args_str}"))
            }
            Block::ToolResult { name, content, .. } => self.text(&format!("{name} {content}")),
        }
    }

    pub fn message(&self, message: &Message) -> usize {
        MESSAGE_OVERHEAD_TOKENS
            + message
                .blocks
                .iter()
                .map(|block| self.block(block))
                .sum::<usize>()
    }

    pub fn messages(&self, messages: &[Message]) -> usize {
        messages.iter().map(|m| self.message(m)).sum()
    }

    pub fn tools(&self, tools: &[ToolSchema]) -> usize {
        tools
            .iter()
            .map(|t| {
                let params = serde_json::to_string(&t.parameters).unwrap_or_default();
                self.text(&format!("{} {} {}", t.name, t.description, params))
            })
            .sum()
    }

    pub fn request_parts(
        &self,
        system: &str,
        messages: &[Message],
        tools: &[ToolSchema],
    ) -> usize {
        self.text(system) + self.messages(messages) + self.tools(tools)
    }

    pub fn request(&self, request: &LlmRequest) -> usize {
        self.request_parts(&request.system, &request.messages, &request.tools)
    }
}
