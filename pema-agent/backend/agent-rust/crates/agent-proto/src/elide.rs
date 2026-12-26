//! Request-only trimming of old tool results.
//!
//! Long `ToolResult` contents from earlier user turns are replaced by a one-line note in the
//! messages sent to the model. Stored history is never touched; `tool_use_id`, `name`,
//! `is_error`, message order and message count stay the same, so every `ToolUse` still has its
//! `ToolResult` and providers accept the request.
//!
//! Cache friendly: whether a result is trimmed depends only on its position (which user turn it
//! belongs to) and its own length, and the note holds only the tool name and the original length.
//! Once a turn is trimmed, every later call renders it as the same string.

//! Lives in `agent-proto` so the turn loop (`core-loop`, request building) and the context
//! manager (`core-context`, the compaction threshold) apply one rule; neither depends on the other.

use crate::{Block, Message, Role};

/// Prefix for every harness-authored note injected into the conversation as a user message.
pub const SYSTEM_NOTE_PREFIX: &str = "[System";

/// Master switch. `false` sends every tool result verbatim, as before.
pub const ELIDE_OLD_TOOL_RESULTS: bool = true;

/// Completed user turns kept verbatim before the current one (the current turn is always kept).
pub const KEEP_PREVIOUS_TURNS: usize = 1;

/// Tool results with at most this many characters are always kept verbatim.
pub const ELIDE_MIN_CHARS: usize = 400;

/// The line that replaces a trimmed tool result.
pub fn elided_note(name: &str, chars: usize) -> String {
    format!(
        "[Earlier result of {name} omitted ({chars} characters) to save space. \
         Call the tool again if you need it.]"
    )
}

/// A message that opens a user turn: a user message right after an assistant message (or at the
/// start), not a harness note. Steered messages that follow tool results or other user messages
/// stay inside the turn they joined.
fn is_turn_start(history: &[Message], index: usize) -> bool {
    let message = &history[index];
    if message.role != Role::User {
        return false;
    }
    if message.text().trim_start().starts_with(SYSTEM_NOTE_PREFIX) {
        return false;
    }
    index == 0 || history[index - 1].role == Role::Assistant
}

/// Index from which history is sent verbatim: the start of the `KEEP_PREVIOUS_TURNS`-th user turn
/// before `turn_start`. Returns 0 (nothing trimmed) when there are not that many earlier turns.
pub fn verbatim_from(history: &[Message], turn_start: usize) -> usize {
    let current = turn_start.min(history.len());
    if KEEP_PREVIOUS_TURNS == 0 {
        return current;
    }
    let mut found = 0usize;
    for index in (0..current).rev() {
        if is_turn_start(history, index) {
            found += 1;
            if found == KEEP_PREVIOUS_TURNS {
                return index;
            }
        }
    }
    0
}

fn elide_message(message: &Message) -> Message {
    let blocks = message
        .blocks
        .iter()
        .map(|block| match block {
            Block::ToolResult {
                tool_use_id,
                name,
                content,
                is_error,
            } => {
                let chars = content.chars().count();
                if chars > ELIDE_MIN_CHARS {
                    Block::ToolResult {
                        tool_use_id: tool_use_id.clone(),
                        name: name.clone(),
                        content: elided_note(name, chars),
                        is_error: *is_error,
                    }
                } else {
                    block.clone()
                }
            }
            other => other.clone(),
        })
        .collect();
    Message {
        role: message.role,
        blocks,
        usage: message.usage.clone(),
    }
}

/// `history[first_kept..]` as it should be sent to the model: long tool results of turns older
/// than `KEEP_PREVIOUS_TURNS` before `turn_start` become a one-line note.
pub fn elide_old_tool_results(
    history: &[Message],
    first_kept: usize,
    turn_start: usize,
) -> Vec<Message> {
    let start = first_kept.min(history.len());
    let visible = &history[start..];
    if !ELIDE_OLD_TOOL_RESULTS {
        return visible.to_vec();
    }
    let cutoff = verbatim_from(history, turn_start);
    visible
        .iter()
        .enumerate()
        .map(|(offset, message)| {
            if start + offset >= cutoff {
                message.clone()
            } else {
                elide_message(message)
            }
        })
        .collect()
}
