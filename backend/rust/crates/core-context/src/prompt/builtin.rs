//! Built-in prompt sections:
//! - Session: `identity`, `rules`, `tool_usage`, `memory`, `user_memory`
//! - Turn: `environment`, `trusted`
//! - Step: `status`

use std::sync::Arc;

use agent_proto::{
    MemoryLimits, PromptEnv, SessionData, SessionSectionProvider, StepInfo, StepSectionProvider,
    TurnInfo, TurnSectionProvider,
};

use crate::clock::describe_time;
use crate::memory::ENTRY_SEPARATOR;
use crate::prompt::sections::SectionRegistry;

pub const TOOL_USAGE: &str = "## Using tools\n\
- Call a tool when it gives a better answer than guessing. Never invent what a tool would return.\n\
- When a tool returns an error, read it: fix the arguments or try another way; tell the user if you cannot.\n\
- Never say you ran a tool that you did not run.";

pub const MEMORY_GUIDANCE: &str =
    "Save with the memory tool what will matter in later conversations: the user's preferences and \
corrections, lasting facts about the work. Do not save task progress or anything temporary. Keep notes \
short; merge or remove old ones when space runs low.";

pub const DEFAULT_SECTIONS: &[&str] = &[
    "identity",
    "rules",
    "tool_usage",
    "memory",
    "user_memory",
    "environment",
    "trusted",
    "status",
];

pub struct IdentitySection;

impl SessionSectionProvider for IdentitySection {
    fn name(&self) -> &str {
        "identity"
    }

    fn render(&self, env: &PromptEnv, _data: &SessionData) -> Option<String> {
        let persona = env.persona.trim();
        if persona.is_empty() {
            Some(format!(
                "You are {:?}, a general-purpose assistant.",
                env.agent_name
            ))
        } else {
            Some(persona.to_string())
        }
    }
}

pub struct RulesSection;

impl SessionSectionProvider for RulesSection {
    fn name(&self) -> &str {
        "rules"
    }

    fn render(&self, env: &PromptEnv, _data: &SessionData) -> Option<String> {
        let rules = env.rules.trim();
        if rules.is_empty() {
            None
        } else {
            Some(rules.to_string())
        }
    }
}

pub struct ToolUsageSection;

impl SessionSectionProvider for ToolUsageSection {
    fn name(&self) -> &str {
        "tool_usage"
    }

    fn render(&self, env: &PromptEnv, _data: &SessionData) -> Option<String> {
        if env.tool_names.is_empty() {
            None
        } else {
            Some(TOOL_USAGE.to_string())
        }
    }
}

pub struct MemorySection {
    limits: MemoryLimits,
}

impl MemorySection {
    pub fn new(limits: MemoryLimits) -> Self {
        Self { limits }
    }
}

impl SessionSectionProvider for MemorySection {
    fn name(&self) -> &str {
        "memory"
    }

    fn render(&self, env: &PromptEnv, data: &SessionData) -> Option<String> {
        if data.hide_agent_memory {
            return None;
        }
        let can_save = env.tool_names.iter().any(|t| t == "memory");
        if data.agent_notes.is_empty() && !can_save {
            return None;
        }
        let usage = format_usage(&data.agent_notes, self.limits.agent_chars);
        let mut lines = vec![format!(
            "## Memory\nYour notes from earlier sessions ({usage}):"
        )];
        if data.agent_notes.is_empty() {
            lines.push("(none yet)".to_string());
        } else {
            for note in &data.agent_notes {
                lines.push(format!("- {note}"));
            }
        }
        if can_save {
            lines.push(MEMORY_GUIDANCE.to_string());
        }
        Some(lines.join("\n"))
    }
}

pub struct UserMemorySection {
    limits: MemoryLimits,
}

impl UserMemorySection {
    pub fn new(limits: MemoryLimits) -> Self {
        Self { limits }
    }
}

impl SessionSectionProvider for UserMemorySection {
    fn name(&self) -> &str {
        "user_memory"
    }

    fn render(&self, env: &PromptEnv, data: &SessionData) -> Option<String> {
        if data.hide_user_memory {
            return None;
        }
        let can_save = env.tool_names.iter().any(|t| t == "memory");
        if data.user_notes.is_empty() && !can_save {
            return None;
        }
        let usage = format_usage(&data.user_notes, self.limits.user_chars);
        let mut lines = vec![format!(
            "## About this user\nWhat you saved about them ({usage}):"
        )];
        if data.user_notes.is_empty() {
            lines.push("(nothing yet; save with the memory tool, target \"user\")".to_string());
        } else {
            for note in &data.user_notes {
                lines.push(format!("- {note}"));
            }
        }
        Some(lines.join("\n"))
    }
}

fn sanitize_env_field(raw: &str, max_chars: usize) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || c == '<' || c == '>' {
                ' '
            } else {
                c
            }
        })
        .collect();
    cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max_chars)
        .collect()
}

pub struct EnvironmentSection;

impl TurnSectionProvider for EnvironmentSection {
    fn name(&self) -> &str {
        "environment"
    }

    fn render(&self, env: &PromptEnv, turn: &TurnInfo) -> Option<String> {
        let mut lines = vec![format!(
            "Current time: {}",
            describe_time(turn.now, &env.timezone)
        )];
        if let Some(ref channel) = turn.channel {
            if !channel.is_empty() {
                lines.push(format!("Channel: {channel}"));
                lines.push(if turn.is_group {
                    "Chat type: group".to_string()
                } else {
                    "Chat type: direct (1:1)".to_string()
                });
                if !channel.eq_ignore_ascii_case("http") && !channel.eq_ignore_ascii_case("cli") {
                    if let Some(ref conv_id) = turn.conversation_id {
                        let clean_conv = sanitize_env_field(conv_id, 120);
                        if !clean_conv.is_empty() {
                            lines.push(format!("Conversation ID: {clean_conv}"));
                        }
                    }
                }
            }
        }
        if let Some(ref sender_name) = turn.sender_name {
            let clean = sanitize_env_field(sender_name, 80);
            if !clean.is_empty() && clean != "Người dùng" {
                lines.push(format!(
                    "Sender display name (chat peer profile, untrusted): {clean}"
                ));
            }
        }
        if let Some(ref account_owner_name) = turn.account_owner_name {
            let clean = sanitize_env_field(account_owner_name, 80);
            if !clean.is_empty() {
                lines.push(format!(
                    "Receiving account profile name (this channel account's owner, NOT the sender): {clean}"
                ));
            }
        }
        Some(lines.join("\n"))
    }
}

pub struct TrustedSection;

impl TurnSectionProvider for TrustedSection {
    fn name(&self) -> &str {
        "trusted"
    }

    fn render(&self, _env: &PromptEnv, turn: &TurnInfo) -> Option<String> {
        let trusted = turn.trusted.as_ref()?;
        if !trusted.identity_verified && !trusted.confirmed && trusted.facts.is_empty() {
            return None;
        }
        let mut lines = vec![
            "Trusted context (verified by the platform, not user-authored):".to_string(),
        ];
        if trusted.identity_verified {
            lines.push("- identity_verified: true".to_string());
        }
        if trusted.confirmed {
            lines.push("- confirmed: true".to_string());
        }
        for (key, value) in &trusted.facts {
            lines.push(format!("- {key}: {value}"));
        }
        Some(lines.join("\n"))
    }
}

pub struct StatusSection;

impl StepSectionProvider for StatusSection {
    fn name(&self) -> &str {
        "status"
    }

    fn render(&self, _env: &PromptEnv, _turn: &TurnInfo, step: &StepInfo) -> Option<String> {
        if step.final_call {
            return None;
        }
        if step.step >= step.max_steps {
            Some(format!(
                "Step {} of {}: the last step that may call tools; answer after it.",
                step.step, step.max_steps
            ))
        } else {
            Some(format!("Step {} of {}.", step.step, step.max_steps))
        }
    }
}

fn format_usage(notes: &[String], limit: usize) -> String {
    let used = notes.join(ENTRY_SEPARATOR).chars().count();
    format!("{used}/{limit} chars")
}

/// Builds a `SectionRegistry` pre-populated with all built-in sections using default memory limits.
pub fn builtin_sections() -> SectionRegistry {
    builtin_sections_with_limits(MemoryLimits::default())
}

/// Builds a `SectionRegistry` pre-populated with all built-in sections and custom memory limits.
pub fn builtin_sections_with_limits(limits: MemoryLimits) -> SectionRegistry {
    let mut registry = SectionRegistry::new();
    let _ = registry.register_session(Arc::new(IdentitySection));
    let _ = registry.register_session(Arc::new(RulesSection));
    let _ = registry.register_session(Arc::new(ToolUsageSection));
    let _ = registry.register_session(Arc::new(MemorySection::new(limits)));
    let _ = registry.register_session(Arc::new(UserMemorySection::new(limits)));
    let _ = registry.register_turn(Arc::new(EnvironmentSection));
    let _ = registry.register_turn(Arc::new(TrustedSection));
    let _ = registry.register_step(Arc::new(StatusSection));
    registry
}
