//! Turn loop engine, `TurnGraphSpec` walker, loop guard, history repair, retry policy,
//! graph validation rules (H3), and pure case rules & steering tools.

pub mod cases;
pub mod elide;
pub mod graph_rules;
pub mod guard;
pub mod repair;
pub mod retry;
pub mod run_turn;

pub use agent_proto::*;

pub use cases::{
    after_error, apply, blocked, decision_from_json, decision_to_json, make_case_tools,
    new_record, parse_turn_message_id, turn_message_id, turn_text, turn_text_for_node,
    validate_decision, CaseBlock, CaseDoneTool, CaseWaitUntilTool, CASE_MARK, MAX_REASON_CHARS,
    MAX_WHY_CHARS, NO_CASE_MESSAGE, TURN_PREFIX,
};
pub use graph_rules::{check_case_spec, check_graph, check_turn_graph_spec, valid_graph_name};
pub use guard::{
    canonical_arguments, canonical_arguments_block, GuardNote, GuardReason, LoopGuard,
    LoopGuardPolicy, GENTLE_REMINDER,
};
pub use repair::{missing_tool_results, INTERRUPTED_TEXT};
pub use retry::{is_retryable, RetryPolicy};
pub use run_turn::{
    flush_memory, usage_detail, SteerSource, TurnRunner, CHECKED_NOTE_PREFIX,
    CHECKED_NOTE_SUFFIX, FLUSH_NOTE, FLUSH_STEPS, MEMORY_TOOL, SYSTEM_NOTE_PREFIX,
    TRACE_WRITE_TIMEOUT_S, UNSENT_NOTE,
};
