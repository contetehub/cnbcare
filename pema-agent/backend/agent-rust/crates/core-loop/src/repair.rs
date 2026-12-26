//! Repairs a history left invalid by a run that stopped between storing a tool call
//! and storing its result (e.g. a crash or deploy mid-turn). Providers refuse a tool
//! call without a matching result, so without this every subsequent turn would fail.

use std::collections::HashSet;

use agent_proto::{Block, Message, Role};

pub const INTERRUPTED_TEXT: &str =
    "Interrupted: the previous run stopped before this tool call returned, so its effect is unknown. \
     Check before repeating it.";

/// Returns synthetic error `Message::Tool` entries for every `Block::ToolUse` in the
/// last assistant message that lacks a matching `Block::ToolResult` in subsequent messages.
/// Returns an empty vector when the history is already valid.
pub fn missing_tool_results(history: &[Message]) -> Vec<Message> {
    let Some(last) = history.iter().rposition(|m| m.role == Role::Assistant) else {
        return Vec::new();
    };

    let answered: HashSet<&str> = history[last + 1..]
        .iter()
        .flat_map(|m| m.blocks.iter())
        .filter_map(|b| match b {
            Block::ToolResult { tool_use_id, .. } => Some(tool_use_id.as_str()),
            _ => None,
        })
        .collect();

    history[last]
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::ToolUse { id, name, .. } if !answered.contains(id.as_str()) => {
                Some(Message::tool_results(vec![Block::ToolResult {
                    tool_use_id: id.clone(),
                    name: name.clone(),
                    content: INTERRUPTED_TEXT.to_string(),
                    is_error: true,
                }]))
            }
            _ => None,
        })
        .collect()
}
