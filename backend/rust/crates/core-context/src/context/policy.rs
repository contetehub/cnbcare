//! Context compaction policy: when to compact and how much recent history to keep verbatim.

use thiserror::Error;

use crate::context::tokens::DEFAULT_CHARS_PER_TOKEN;

pub const DEFAULT_WINDOW_TOKENS: usize = 128_000;
pub const DEFAULT_COMPACT_AT: f64 = 0.75;
pub const DEFAULT_KEEP_RECENT_RATIO: f64 = 0.20;

#[derive(Debug, Clone, Error)]
#[error("{0}")]
pub struct ContextPolicyError(pub String);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContextPolicy {
    pub window_tokens: usize,
    pub compact_at: f64,
    pub keep_recent_ratio: f64,
    pub chars_per_token: f64,
}

impl Default for ContextPolicy {
    fn default() -> Self {
        Self {
            window_tokens: DEFAULT_WINDOW_TOKENS,
            compact_at: DEFAULT_COMPACT_AT,
            keep_recent_ratio: DEFAULT_KEEP_RECENT_RATIO,
            chars_per_token: DEFAULT_CHARS_PER_TOKEN,
        }
    }
}

impl ContextPolicy {
    pub fn new(
        window_tokens: usize,
        compact_at: f64,
        keep_recent_ratio: f64,
        chars_per_token: f64,
    ) -> Result<Self, ContextPolicyError> {
        if window_tokens < 1 {
            return Err(ContextPolicyError(
                "window_tokens must be at least 1".to_string(),
            ));
        }
        if !compact_at.is_finite() || compact_at <= 0.0 || compact_at > 1.0 {
            return Err(ContextPolicyError(
                "compact_at must be in (0, 1]".to_string(),
            ));
        }
        if !keep_recent_ratio.is_finite()
            || keep_recent_ratio < 0.0
            || keep_recent_ratio >= 1.0
        {
            return Err(ContextPolicyError(
                "keep_recent_ratio must be in [0, 1)".to_string(),
            ));
        }
        if !chars_per_token.is_finite() || chars_per_token <= 0.0 {
            return Err(ContextPolicyError(
                "chars_per_token must be positive".to_string(),
            ));
        }
        Ok(Self {
            window_tokens,
            compact_at,
            keep_recent_ratio,
            chars_per_token,
        })
    }

    pub fn with_window(window_tokens: usize) -> Result<Self, ContextPolicyError> {
        Self::new(
            window_tokens,
            DEFAULT_COMPACT_AT,
            DEFAULT_KEEP_RECENT_RATIO,
            DEFAULT_CHARS_PER_TOKEN,
        )
    }

    /// Token threshold at which compaction should trigger for a request reserving `max_output_tokens`.
    pub fn threshold(&self, max_output_tokens: u32) -> usize {
        let available = self.window_tokens.saturating_sub(max_output_tokens as usize);
        (available as f64 * self.compact_at) as usize
    }

    /// Token budget of newest turns kept verbatim after compaction.
    pub fn keep_budget(&self, max_output_tokens: u32) -> usize {
        (self.threshold(max_output_tokens) as f64 * self.keep_recent_ratio) as usize
    }
}
