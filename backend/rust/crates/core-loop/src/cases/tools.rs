//! `case_done` and `case_wait_until`: steering tools that let the model signal goal completion
//! or schedule the next wake-up during a case turn via `CaseServicePort::record_pending_decision`.

use std::sync::Arc;

use agent_proto::{
    CaseDecision, CaseServicePort, ToolContext, ToolHandler, ToolNetwork, ToolOutput,
    ToolSpecMeta, WaitFor,
};
use async_trait::async_trait;
use chrono::{DateTime, NaiveDateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::cases::rules::parse_turn_message_id;

pub const MAX_WHY_CHARS: usize = 300;
pub const TOOL_TIMEOUT_S: f64 = 10.0;
pub const MAX_RESULT_CHARS: usize = 4096;

pub const NO_CASE_MESSAGE: &str =
    "There is no case running in this chat: case tools work only during a case's turn.";

pub const DONE_DESCRIPTION: &str =
    "Only during a case (a message starting with [Case): the case's goal is reached. Say in reason how you \
     know (what you checked).";

pub const WAIT_DESCRIPTION: &str =
    "Only during a case (a message starting with [Case): keep the case open and come back to it later. \
     wait_for 'customer': when the customer answers (until, if given, is the latest time to look again). \
     wait_for 'clock': at until. until is an ISO time with its offset, in the future.";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DoneArgs {
    reason: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WaitArgs {
    wait_for: WaitTarget,
    #[serde(default)]
    until: Option<String>,
    #[serde(default)]
    why: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum WaitTarget {
    Customer,
    Clock,
}

impl From<WaitTarget> for WaitFor {
    fn from(value: WaitTarget) -> Self {
        match value {
            WaitTarget::Customer => WaitFor::Customer,
            WaitTarget::Clock => WaitFor::Clock,
        }
    }
}

/// Resolves `(case_id, turn_key)` from `ToolContext`.
/// Accepts `case_turn_key` or `message_id` in `case:<id>:<turn>` format (and `<id>:<turn>` when
/// explicitly provided via `case_turn_key`). Returns `None` outside a case turn.
fn resolve_case_turn(ctx: &ToolContext) -> Option<(i64, String)> {
    if let Some(key) = ctx.case_turn_key.as_deref() {
        if let Some((case_id, _)) = parse_turn_message_id(Some(key)) {
            return Some((case_id, key.to_string()));
        }
        if let Some((case_id, _)) = parse_bare_pair(key) {
            return Some((case_id, key.to_string()));
        }
    }
    if let Some(msg_id) = ctx.message_id.as_deref() {
        if let Some((case_id, _)) = parse_turn_message_id(Some(msg_id)) {
            return Some((case_id, msg_id.to_string()));
        }
    }
    None
}

fn parse_bare_pair(raw: &str) -> Option<(i64, i32)> {
    let mut parts = raw.split(':');
    let first = parts.next()?;
    let second = parts.next()?;
    if parts.next().is_some()
        || first.is_empty()
        || second.is_empty()
        || !first.bytes().all(|b| b.is_ascii_digit())
        || !second.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some((first.parse::<i64>().ok()?, second.parse::<i32>().ok()?))
}

pub struct CaseDoneTool {
    cases: Arc<dyn CaseServicePort>,
    spec: ToolSpecMeta,
}

impl CaseDoneTool {
    pub fn new(cases: Arc<dyn CaseServicePort>) -> Self {
        let spec = ToolSpecMeta {
            name: "case_done".to_string(),
            description: DONE_DESCRIPTION.to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "reason": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": MAX_WHY_CHARS,
                        "description": "How you know the goal is reached."
                    }
                },
                "required": ["reason"],
                "additionalProperties": false
            }),
            timeout_s: TOOL_TIMEOUT_S,
            max_result_chars: MAX_RESULT_CHARS,
            read_only: false,
            prompt_args: Vec::new(),
            network: ToolNetwork::Internal,
        };
        Self { cases, spec }
    }
}

#[async_trait]
impl ToolHandler for CaseDoneTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let parsed: DoneArgs = match serde_json::from_value(args) {
            Ok(v) => v,
            Err(err) => return ToolOutput::err(format!("invalid arguments for case_done: {err}")),
        };

        let reason_len = parsed.reason.chars().count();
        if reason_len == 0 {
            return ToolOutput::err("reason must not be empty.");
        }
        if reason_len > MAX_WHY_CHARS {
            return ToolOutput::err(format!(
                "reason must be at most {MAX_WHY_CHARS} characters."
            ));
        }

        let Some((case_id, turn_key)) = resolve_case_turn(ctx) else {
            return ToolOutput::err(NO_CASE_MESSAGE);
        };

        let decision = CaseDecision {
            done: Some(parsed.reason.clone()),
            note: parsed.reason,
            ..Default::default()
        };

        match self
            .cases
            .record_pending_decision(case_id, &turn_key, decision)
            .await
        {
            Ok(()) => ToolOutput::ok("Case closed as done."),
            Err(err) => ToolOutput::err(err.to_string()),
        }
    }
}

pub struct CaseWaitUntilTool {
    cases: Arc<dyn CaseServicePort>,
    spec: ToolSpecMeta,
}

impl CaseWaitUntilTool {
    pub fn new(cases: Arc<dyn CaseServicePort>) -> Self {
        let spec = ToolSpecMeta {
            name: "case_wait_until".to_string(),
            description: WAIT_DESCRIPTION.to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "wait_for": {
                        "type": "string",
                        "enum": ["customer", "clock"]
                    },
                    "until": {
                        "type": ["string", "null"],
                        "format": "date-time",
                        "description": "ISO time with offset, e.g. 2026-10-23T09:00:00+07:00."
                    },
                    "why": {
                        "type": "string",
                        "maxLength": MAX_WHY_CHARS,
                        "default": ""
                    }
                },
                "required": ["wait_for"],
                "additionalProperties": false
            }),
            timeout_s: TOOL_TIMEOUT_S,
            max_result_chars: MAX_RESULT_CHARS,
            read_only: false,
            prompt_args: Vec::new(),
            network: ToolNetwork::Internal,
        };
        Self { cases, spec }
    }
}

#[async_trait]
impl ToolHandler for CaseWaitUntilTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let parsed: WaitArgs = match serde_json::from_value(args) {
            Ok(v) => v,
            Err(err) => {
                return ToolOutput::err(format!("invalid arguments for case_wait_until: {err}"));
            }
        };

        if parsed.why.chars().count() > MAX_WHY_CHARS {
            return ToolOutput::err(format!(
                "why must be at most {MAX_WHY_CHARS} characters."
            ));
        }

        let (decision, wake_display) = match build_wait_decision(parsed, ctx.now) {
            Ok(pair) => pair,
            Err(msg) => return ToolOutput::err(msg),
        };

        let Some((case_id, turn_key)) = resolve_case_turn(ctx) else {
            return ToolOutput::err(NO_CASE_MESSAGE);
        };

        match self
            .cases
            .record_pending_decision(case_id, &turn_key, decision)
            .await
        {
            Ok(()) => {
                let when = wake_display.unwrap_or_else(|| "the customer answers".to_string());
                ToolOutput::ok(format!("Case waits until {when}."))
            }
            Err(err) => ToolOutput::err(err.to_string()),
        }
    }
}

fn build_wait_decision(
    args: WaitArgs,
    now: DateTime<Utc>,
) -> Result<(CaseDecision, Option<String>), String> {
    let Some(until_raw) = args.until.filter(|s| !s.trim().is_empty()) else {
        if args.wait_for == WaitTarget::Clock {
            return Err("wait_for 'clock' needs until.".to_string());
        }
        return Ok((
            CaseDecision {
                wait_for: Some(WaitFor::Customer),
                note: args.why,
                ..Default::default()
            },
            None,
        ));
    };

    let parsed_fixed = match DateTime::parse_from_rfc3339(&until_raw) {
        Ok(dt) => dt,
        Err(_) => {
            if is_naive_iso_datetime(&until_raw) {
                return Err("until needs its offset (e.g. +07:00).".to_string());
            }
            return Err("until must be an ISO time with its offset (e.g. 2026-10-23T09:00:00+07:00).".to_string());
        }
    };

    let wake_utc = parsed_fixed.with_timezone(&Utc);
    if wake_utc <= now {
        return Err("until must be in the future.".to_string());
    }

    let decision = CaseDecision {
        wait_for: Some(args.wait_for.into()),
        wake_at: Some(wake_utc),
        note: args.why,
        ..Default::default()
    };
    Ok((decision, Some(parsed_fixed.to_rfc3339())))
}

fn is_naive_iso_datetime(s: &str) -> bool {
    const FORMATS: &[&str] = &[
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ];
    FORMATS
        .iter()
        .any(|fmt| NaiveDateTime::parse_from_str(s.trim(), fmt).is_ok())
}

/// Builds the pair of case steering tools (`case_done`, `case_wait_until`).
pub fn make_case_tools(cases: Arc<dyn CaseServicePort>) -> Vec<Arc<dyn ToolHandler>> {
    vec![
        Arc::new(CaseDoneTool::new(Arc::clone(&cases))),
        Arc::new(CaseWaitUntilTool::new(cases)),
    ]
}
