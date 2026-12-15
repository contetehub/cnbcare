//! Detects a turn that goes round in circles: consecutive identical tool calls
//! (arguments compared with sorted keys) or consecutive tool errors.

use std::collections::BTreeSet;
use std::fmt;

use agent_proto::{Block, LoopConfig};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const GENTLE_REMINDER: &str =
    "You are repeating the exact same tool call with identical arguments. Carefully analyse the previous \
     result before calling again: if the task is not complete, try a different approach or different \
     arguments instead of repeating the call.";

pub const ERROR_REMINDER_PREFIX: &str = "The last ";
pub const ERROR_REMINDER_SUFFIX: &str =
    " tool calls failed. Read the error messages: fix the arguments, try a different tool, \
     or answer with what you have and say what did not work.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardReason {
    Repeat,
    Errors,
}

impl GuardReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Repeat => "repeat",
            Self::Errors => "errors",
        }
    }
}

impl fmt::Display for GuardReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopGuardPolicy {
    pub repeat_thresholds: Vec<usize>,
    /// Identical calls in a row after which the turn stops using tools; `None` only reminds.
    pub stop_after_repeats: Option<usize>,
    pub error_streak_remind: Option<usize>,
    pub error_streak_stop: Option<usize>,
    /// Tool names that neither count toward nor break a run of identical calls.
    pub exclude: Vec<String>,
    pub preview_chars: usize,
}

impl Default for LoopGuardPolicy {
    fn default() -> Self {
        Self {
            repeat_thresholds: vec![3, 5, 8],
            stop_after_repeats: Some(10),
            error_streak_remind: Some(3),
            error_streak_stop: Some(5),
            exclude: Vec::new(),
            preview_chars: 500,
        }
    }
}

impl LoopGuardPolicy {
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.repeat_thresholds.is_empty()
            || self.repeat_thresholds.iter().any(|&t| t < 2)
        {
            anyhow::bail!("repeat_thresholds: whole numbers of 2 or more, without duplicates");
        }
        let unique: BTreeSet<usize> = self.repeat_thresholds.iter().copied().collect();
        if unique.len() != self.repeat_thresholds.len() {
            anyhow::bail!("repeat_thresholds: whole numbers of 2 or more, without duplicates");
        }
        if let (Some(stop), Some(&max_t)) = (self.stop_after_repeats, unique.iter().next_back()) {
            if stop <= max_t {
                anyhow::bail!("stop_after_repeats must be above the last repeat threshold");
            }
        }
        if self.error_streak_remind.is_some_and(|v| v < 1)
            || self.error_streak_stop.is_some_and(|v| v < 1)
        {
            anyhow::bail!("error streak limits must be at least 1");
        }
        if let (Some(remind), Some(stop)) = (self.error_streak_remind, self.error_streak_stop) {
            if stop <= remind {
                anyhow::bail!("error_streak_stop must be above error_streak_remind");
            }
        }
        if self.preview_chars < 1 {
            anyhow::bail!("preview_chars must be at least 1");
        }
        Ok(())
    }

    /// Builds a valid `LoopGuardPolicy` from a `LoopConfig`, sanitizing out-of-range values gracefully.
    pub fn from_loop_config(cfg: &LoopConfig) -> Self {
        let mut thresholds: Vec<usize> = cfg
            .repeat_thresholds
            .iter()
            .copied()
            .filter(|&t| t >= 2)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if thresholds.is_empty() {
            thresholds = vec![3, 5, 8];
        }

        let stop_after_repeats = if cfg.stop_after_repeats == 0 {
            None
        } else {
            let max_t = thresholds.iter().copied().max().unwrap_or(8);
            Some(cfg.stop_after_repeats.max(max_t + 1))
        };

        let error_streak_remind = if cfg.error_streak_remind == 0 {
            None
        } else {
            Some(cfg.error_streak_remind)
        };
        let error_streak_stop = if cfg.error_streak_stop == 0 {
            None
        } else {
            let min_stop = error_streak_remind.map_or(1, |r| r + 1);
            Some(cfg.error_streak_stop.max(min_stop))
        };

        Self {
            repeat_thresholds: thresholds,
            stop_after_repeats,
            error_streak_remind,
            error_streak_stop,
            exclude: Vec::new(),
            preview_chars: 500,
        }
    }

    pub fn sorted_thresholds(&self) -> Vec<usize> {
        let mut out = self.repeat_thresholds.clone();
        out.sort_unstable();
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardNote {
    pub reason: GuardReason,
    pub tool: String,
    pub count: usize,
    /// What the model reads in its next request; empty when the turn stops.
    pub text: String,
    pub stop: bool,
}

#[derive(Debug, Clone)]
pub struct LoopGuard {
    policy: LoopGuardPolicy,
    key: Option<String>,
    repeats: usize,
    errors: usize,
}

impl Default for LoopGuard {
    fn default() -> Self {
        Self::new(LoopGuardPolicy::default())
    }
}

impl LoopGuard {
    pub fn new(policy: LoopGuardPolicy) -> Self {
        Self {
            policy,
            key: None,
            repeats: 0,
            errors: 0,
        }
    }

    pub fn policy(&self) -> &LoopGuardPolicy {
        &self.policy
    }

    /// Counts one finished tool call; returns any reminders or stop directives triggered.
    pub fn observe(&mut self, use_block: &Block, result_block: &Block) -> Vec<GuardNote> {
        let (name, args, raw_args) = match use_block {
            Block::ToolUse {
                name,
                args,
                raw_args,
                ..
            } => (name.as_str(), args, raw_args.as_deref()),
            _ => return Vec::new(),
        };
        let is_error = match result_block {
            Block::ToolResult { is_error, .. } => *is_error,
            _ => false,
        };
        self.observe_call(name, args, raw_args, is_error)
    }

    pub fn observe_call(
        &mut self,
        tool_name: &str,
        args: &Value,
        raw_args: Option<&str>,
        is_error: bool,
    ) -> Vec<GuardNote> {
        let mut notes = Vec::new();
        let excluded = self.policy.exclude.iter().any(|e| e == tool_name);

        if !excluded {
            let canonical = canonical_arguments(args, raw_args);
            let key = format!("{tool_name}\0{canonical}");
            if self.key.as_deref() == Some(key.as_str()) {
                self.repeats += 1;
            } else {
                self.repeats = 1;
                self.key = Some(key);
            }

            if let Some(stop_at) = self.policy.stop_after_repeats {
                if self.repeats >= stop_at {
                    notes.push(GuardNote {
                        reason: GuardReason::Repeat,
                        tool: tool_name.to_string(),
                        count: self.repeats,
                        text: String::new(),
                        stop: true,
                    });
                } else if self.policy.repeat_thresholds.contains(&self.repeats) {
                    let first = self
                        .policy
                        .sorted_thresholds()
                        .into_iter()
                        .next()
                        .unwrap_or(self.repeats);
                    let text = if self.repeats == first {
                        GENTLE_REMINDER.to_string()
                    } else {
                        detailed_reminder(tool_name, self.repeats, &canonical, self.policy.preview_chars)
                    };
                    notes.push(GuardNote {
                        reason: GuardReason::Repeat,
                        tool: tool_name.to_string(),
                        count: self.repeats,
                        text,
                        stop: false,
                    });
                }
            } else if self.policy.repeat_thresholds.contains(&self.repeats) {
                let first = self
                    .policy
                    .sorted_thresholds()
                    .into_iter()
                    .next()
                    .unwrap_or(self.repeats);
                let text = if self.repeats == first {
                    GENTLE_REMINDER.to_string()
                } else {
                    detailed_reminder(tool_name, self.repeats, &canonical, self.policy.preview_chars)
                };
                notes.push(GuardNote {
                    reason: GuardReason::Repeat,
                    tool: tool_name.to_string(),
                    count: self.repeats,
                    text,
                    stop: false,
                });
            }
        }

        if is_error {
            self.errors += 1;
        } else {
            self.errors = 0;
        }

        if let Some(stop_at) = self.policy.error_streak_stop {
            if self.errors >= stop_at {
                notes.push(GuardNote {
                    reason: GuardReason::Errors,
                    tool: tool_name.to_string(),
                    count: self.errors,
                    text: String::new(),
                    stop: true,
                });
                return notes;
            }
        }
        if let Some(remind_at) = self.policy.error_streak_remind {
            if self.errors == remind_at {
                notes.push(GuardNote {
                    reason: GuardReason::Errors,
                    tool: tool_name.to_string(),
                    count: self.errors,
                    text: format!(
                        "{ERROR_REMINDER_PREFIX}{}{ERROR_REMINDER_SUFFIX}",
                        self.errors
                    ),
                    stop: false,
                });
            }
        }

        notes
    }
}

/// Serializes tool arguments deterministically with all JSON object keys sorted
/// and compact separators (`","` and `":"`), falling back to `raw_args` when
/// `args` is empty/null and `raw_args` was provided.
pub fn canonical_arguments(args: &Value, raw_args: Option<&str>) -> String {
    let args_empty = match args {
        Value::Null => true,
        Value::Object(map) => map.is_empty(),
        _ => false,
    };
    if let Some(raw) = raw_args {
        if args_empty {
            return raw.to_string();
        }
    }
    let mut out = String::new();
    write_canonical_json(args, &mut out);
    out
}

pub fn canonical_arguments_block(block: &Block) -> String {
    match block {
        Block::ToolUse { args, raw_args, .. } => canonical_arguments(args, raw_args.as_deref()),
        _ => String::new(),
    }
}

fn write_canonical_json(val: &Value, out: &mut String) {
    match val {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => {
            if let Ok(encoded) = serde_json::to_string(s) {
                out.push_str(&encoded);
            }
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if let Ok(encoded) = serde_json::to_string(k) {
                    out.push_str(&encoded);
                }
                out.push(':');
                if let Some(v) = map.get(*k) {
                    write_canonical_json(v, out);
                }
            }
            out.push('}');
        }
    }
}

fn detailed_reminder(tool: &str, count: usize, canonical: &str, cap: usize) -> String {
    let char_count = canonical.chars().count();
    let shown = if char_count <= cap {
        canonical.to_string()
    } else {
        let prefix: String = canonical.chars().take(cap).collect();
        format!("{prefix}… (+{} more chars)", char_count - cap)
    };
    format!(
        "Repeated tool call detected:\n\
         - tool: {tool}\n\
         - consecutive_calls: {count}\n\
         - arguments: {shown}\n\
         The repeated calls are not making progress. Do not call this tool with these exact arguments again. \
         Inspect the latest result and choose a different action, different arguments, or finish the task if \
         enough evidence has been gathered."
    )
}
