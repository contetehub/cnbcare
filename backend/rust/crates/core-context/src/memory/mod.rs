//! Cross-session agent & user memory service, in-memory backend, and built-in `"memory"` tool.

pub mod service;
pub mod tool;

pub use service::{
    parse_entries, InMemoryMemoryBackend, MemoryChange, MemoryEditError, MemoryError,
    MemoryService, MemorySnapshot, AGENT_NOTES_CHARS, ENTRY_SEPARATOR, MATCHES_SHOWN,
    SAVE_ATTEMPTS, USER_NOTES_CHARS,
};
pub use tool::{
    make_memory_tool, MemoryAction, MemoryArgs, MemoryTool, MEMORY_TOOL_DESCRIPTION,
    MEMORY_TOOL_MAX_RESULT_CHARS, MEMORY_TOOL_NAME, STORAGE_TOOL_TIMEOUT_S,
};
