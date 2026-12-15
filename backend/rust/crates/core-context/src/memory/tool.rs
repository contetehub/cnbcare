//! `memory` tool implementing `agent_proto::ToolHandler` (`add`, `replace`, `remove`).

use std::sync::Arc;

use agent_proto::{
    MemoryKey, MemoryTarget, ToolContext, ToolHandler, ToolNetwork, ToolOutput, ToolSpecMeta,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::memory::service::{MemoryChange, MemoryEditError, MemoryError, MemoryService};

pub const MEMORY_TOOL_NAME: &str = "memory";
pub const STORAGE_TOOL_TIMEOUT_S: f64 = 30.0;
pub const MEMORY_TOOL_MAX_RESULT_CHARS: usize = 4_000;

pub const MEMORY_TOOL_DESCRIPTION: &str =
    "Keep a note for later sessions. target 'agent': your notes about the work and its environment; \
target 'user': notes about the person you are talking to. action 'add' needs content; 'replace' needs \
old_text (a unique part of an existing note) and content; 'remove' needs old_text. Saved notes reach \
your prompt in the next session.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryAction {
    Add,
    Replace,
    Remove,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryArgs {
    pub action: MemoryAction,
    pub target: MemoryTarget,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub old_text: Option<String>,
}

/// Built-in `"memory"` tool handler supporting `add`, `replace`, and `remove` on `agent` and `user` notes.
pub struct MemoryTool {
    service: Arc<MemoryService>,
    agent_override: Option<String>,
    spec: ToolSpecMeta,
}

impl MemoryTool {
    /// Creates a `MemoryTool` that scopes notes to `ctx.agent`.
    pub fn new(service: Arc<MemoryService>) -> Self {
        Self::build(service, None)
    }

    /// Creates a `MemoryTool` pinned to an explicit `agent` name.
    pub fn for_agent(service: Arc<MemoryService>, agent: impl Into<String>) -> Self {
        Self::build(service, Some(agent.into()))
    }

    fn build(service: Arc<MemoryService>, agent_override: Option<String>) -> Self {
        let spec = ToolSpecMeta {
            name: MEMORY_TOOL_NAME.to_string(),
            description: MEMORY_TOOL_DESCRIPTION.to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["add", "replace", "remove"],
                        "description": "Whether to add, replace, or remove a note."
                    },
                    "target": {
                        "type": "string",
                        "enum": ["agent", "user"],
                        "description": "Which memory store to edit: 'agent' or 'user'."
                    },
                    "content": {
                        "type": "string",
                        "description": "The new note, for add and replace."
                    },
                    "old_text": {
                        "type": "string",
                        "description": "A part of the existing note to replace or remove; it must match one note."
                    }
                },
                "required": ["action", "target"],
                "additionalProperties": false
            }),
            timeout_s: STORAGE_TOOL_TIMEOUT_S,
            max_result_chars: MEMORY_TOOL_MAX_RESULT_CHARS,
            read_only: false,
            prompt_args: vec!["content".to_string()],
            network: ToolNetwork::Internal,
        };
        Self {
            service,
            agent_override,
            spec,
        }
    }
}

pub fn make_memory_tool(service: Arc<MemoryService>, agent: impl Into<String>) -> Arc<dyn ToolHandler> {
    Arc::new(MemoryTool::for_agent(service, agent))
}

#[async_trait]
impl ToolHandler for MemoryTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let parsed: MemoryArgs = match serde_json::from_value(args) {
            Ok(v) => v,
            Err(err) => return ToolOutput::err(format!("Invalid memory arguments: {err}")),
        };

        let user_id = match parsed.target {
            MemoryTarget::User => {
                let Some(uid) = ctx.user_id.as_deref().filter(|u| !u.is_empty()) else {
                    return ToolOutput::err("There is no known user in this conversation.");
                };
                uid.to_string()
            }
            MemoryTarget::Agent => String::new(),
        };

        let agent = self
            .agent_override
            .clone()
            .unwrap_or_else(|| ctx.agent.clone());

        let key = MemoryKey {
            tenant_id: ctx.tenant_id.clone(),
            agent,
            target: parsed.target.clone(),
            user_id,
        };

        let result = apply_action(&self.service, &key, &parsed).await;
        match result {
            Ok(change) => ToolOutput::ok(describe_change(&parsed.target, &change)),
            Err(MemoryError::Edit(err)) => ToolOutput::err(err.to_string()),
            Err(MemoryError::Backend(err)) => {
                tracing::error!(error = %err, "memory backend failure");
                ToolOutput::err(format!("Memory storage error: {err}"))
            }
        }
    }
}

async fn apply_action(
    service: &MemoryService,
    key: &MemoryKey,
    args: &MemoryArgs,
) -> Result<MemoryChange, MemoryError> {
    match args.action {
        MemoryAction::Add => {
            let content = required(args.content.as_deref(), "content")?;
            service.add(key, content).await
        }
        MemoryAction::Replace => {
            let old_text = required(args.old_text.as_deref(), "old_text")?;
            let content = required(args.content.as_deref(), "content")?;
            service.replace(key, old_text, content).await
        }
        MemoryAction::Remove => {
            let old_text = required(args.old_text.as_deref(), "old_text")?;
            service.remove(key, old_text).await
        }
    }
}

fn required<'a>(value: Option<&'a str>, field: &str) -> Result<&'a str, MemoryEditError> {
    value.ok_or_else(|| MemoryEditError(format!("This action needs {field}.")))
}

fn describe_change(target: &MemoryTarget, change: &MemoryChange) -> String {
    let target_name = match target {
        MemoryTarget::Agent => "agent",
        MemoryTarget::User => "user",
    };
    let usage = format!(
        "{target_name} memory: {} notes, {}/{} chars",
        change.entries.len(),
        change.used,
        change.limit
    );
    if !change.changed {
        format!("Already saved; nothing changed ({usage}).")
    } else {
        format!("Saved ({usage}). It reaches your prompt in the next session.")
    }
}
