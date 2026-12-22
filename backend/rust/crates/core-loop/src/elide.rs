//! Request-only trimming of old tool results. The rule lives in `agent_proto::elide` so the
//! context manager counts the compaction threshold on the same trimmed history; this module keeps
//! the old `core_loop::elide` path.

pub use agent_proto::elide::*;
