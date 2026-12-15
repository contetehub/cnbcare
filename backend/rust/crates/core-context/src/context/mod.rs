//! Context token estimation, policy budgeting, and conversation compaction.

pub mod compaction;
pub mod policy;
pub mod tokens;

pub use compaction::{
    choose_cut, render_transcript, summary_input, CompactionResult, ContextManager, WindowProvider,
    FALLBACK_NOTE, SUMMARY_OUTPUT_TOKENS, SUMMARY_SYSTEM, TRANSCRIPT_BLOCK_CHARS, TRUNCATED_NOTE,
};
pub use policy::{
    ContextPolicy, ContextPolicyError, DEFAULT_COMPACT_AT, DEFAULT_KEEP_RECENT_RATIO,
    DEFAULT_WINDOW_TOKENS,
};
pub use tokens::{EstimatorError, TokenEstimator, DEFAULT_CHARS_PER_TOKEN, MESSAGE_OVERHEAD_TOKENS};
