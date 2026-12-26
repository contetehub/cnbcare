//! Core context crate: graph validation rules (H3), prompt engine, context compaction,
//! linear-time security guards (threats + secret redaction), and cross-session memory.

pub mod clock;
pub mod context;
pub mod graph_rules;
pub mod guards;
pub mod memory;
pub mod prompt;

pub use clock::{describe_time, parse_timezone, weekday_name, UnknownTimezoneError};
pub use context::{
    choose_cut, render_transcript, summary_input, CompactionResult, ContextManager, ContextPolicy,
    ContextPolicyError, EstimatorError, TokenEstimator, WindowProvider, DEFAULT_CHARS_PER_TOKEN,
    DEFAULT_COMPACT_AT, DEFAULT_KEEP_RECENT_RATIO, DEFAULT_WINDOW_TOKENS, FALLBACK_NOTE,
    MESSAGE_OVERHEAD_TOKENS, SUMMARY_OUTPUT_TOKENS, SUMMARY_SYSTEM, TRANSCRIPT_BLOCK_CHARS,
    TRUNCATED_NOTE,
};
pub use graph_rules::{
    check_graph, is_valid_graph_name, validate_case_spec, validate_turn_graph, CounterCap,
    GraphValidationError,
};
pub use guards::{
    scan_for_threats, GuardScanner, SecretRedactor, ThreatScope, INVISIBLE_CHARS, MAX_SCAN_CHARS,
    MIN_SECRET_VALUE_CHARS, REDACTED,
};
pub use memory::{
    make_memory_tool, parse_entries, InMemoryMemoryBackend, MemoryAction, MemoryArgs, MemoryChange,
    MemoryEditError, MemoryError, MemoryService, MemorySnapshot, MemoryTool, AGENT_NOTES_CHARS,
    ENTRY_SEPARATOR, MATCHES_SHOWN, MEMORY_TOOL_DESCRIPTION, MEMORY_TOOL_MAX_RESULT_CHARS,
    MEMORY_TOOL_NAME, SAVE_ATTEMPTS, STORAGE_TOOL_TIMEOUT_S, USER_NOTES_CHARS,
};
pub use prompt::{
    append_compaction_summary, builtin_sections, builtin_sections_with_limits, with_context,
    EnvironmentSection, FnSessionSection, FnStepSection, FnTurnSection, IdentitySection,
    MemorySection, PromptBuilder, PromptError, PromptSection, RulesSection, SectionRegistry,
    SectionScope, StatusSection, ToolUsageSection, TrustedSection, UserMemorySection,
    CONTEXT_CLOSE, CONTEXT_EXPLAINER, CONTEXT_OPEN, DEFAULT_SECTIONS, FINAL_TURN_NOTE,
    MEMORY_GUIDANCE, SUMMARY_CLOSE, SUMMARY_INTRO, SUMMARY_OPEN, TOOL_USAGE,
};
