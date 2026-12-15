//! Prompt engineering: frozen session prompts, section registry, built-in sections, and `<context>` injection.

pub mod builder;
pub mod builtin;
pub mod sections;

pub use builder::{
    append_compaction_summary, with_context, PromptBuilder, CONTEXT_CLOSE, CONTEXT_EXPLAINER,
    CONTEXT_OPEN, FINAL_TURN_NOTE, SUMMARY_CLOSE, SUMMARY_INTRO, SUMMARY_OPEN,
};
pub use builtin::{
    builtin_sections, builtin_sections_with_limits, EnvironmentSection, IdentitySection,
    MemorySection, RulesSection, StatusSection, ToolUsageSection, TrustedSection,
    UserMemorySection, DEFAULT_SECTIONS, MEMORY_GUIDANCE, TOOL_USAGE,
};
pub use sections::{
    FnSessionSection, FnStepSection, FnTurnSection, PromptError, PromptSection, SectionRegistry,
    SectionScope,
};
