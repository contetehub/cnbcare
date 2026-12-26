//! `get_datetime` built-in tool: current date and time with English weekday in an IANA time zone.

use std::sync::Arc;

use agent_proto::{ToolContext, ToolHandler, ToolNetwork, ToolOutput, ToolSpecMeta};
use async_trait::async_trait;
use chrono::{DateTime, Datelike, SecondsFormat, Utc, Weekday};
use chrono_tz::Tz;
use serde_json::{json, Value};

pub type ClockFn = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

fn weekday_name(day: Weekday) -> &'static str {
    match day {
        Weekday::Mon => "Monday",
        Weekday::Tue => "Tuesday",
        Weekday::Wed => "Wednesday",
        Weekday::Thu => "Thursday",
        Weekday::Fri => "Friday",
        Weekday::Sat => "Saturday",
        Weekday::Sun => "Sunday",
    }
}

/// Formats `moment` as `2026-10-08T14:00:00+07:00 (Thursday, Asia/Ho_Chi_Minh)`.
pub fn describe_time(moment: DateTime<Utc>, timezone: &str) -> Result<String, String> {
    let tz: Tz = timezone
        .parse()
        .map_err(|_| format!("Unknown time zone: {timezone}"))?;
    let local = moment.with_timezone(&tz);
    let iso = local.to_rfc3339_opts(SecondsFormat::Secs, false);
    Ok(format!("{iso} ({}, {timezone})", weekday_name(local.weekday())))
}

pub struct GetDatetimeTool {
    spec: ToolSpecMeta,
    default_timezone: String,
    clock: Option<ClockFn>,
}

impl GetDatetimeTool {
    pub fn new(default_timezone: impl Into<String>, clock: Option<ClockFn>) -> anyhow::Result<Self> {
        let tz = default_timezone.into();
        let _: Tz = tz
            .parse()
            .map_err(|_| anyhow::anyhow!("Unknown time zone: {tz}"))?;
        let spec = ToolSpecMeta {
            name: "get_datetime".to_string(),
            description: "Current date and time, with the weekday, in a time zone.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "timezone": {
                        "type": ["string", "null"],
                        "description": "IANA time zone such as 'Asia/Ho_Chi_Minh' or 'UTC'. Omit it for the agent's default."
                    }
                },
                "additionalProperties": false
            }),
            timeout_s: 5.0,
            max_result_chars: 8_000,
            read_only: true,
            prompt_args: Vec::new(),
            network: ToolNetwork::Internal,
        };
        Ok(Self {
            spec,
            default_timezone: tz,
            clock,
        })
    }
}

#[async_trait]
impl ToolHandler for GetDatetimeTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let tz_name = match args.get("timezone") {
            None | Some(Value::Null) => self.default_timezone.as_str(),
            Some(Value::String(s)) if !s.trim().is_empty() => s.trim(),
            Some(Value::String(_)) => self.default_timezone.as_str(),
            Some(_) => return ToolOutput::err("Invalid arguments: timezone must be a string"),
        };
        let moment = match &self.clock {
            Some(clock) => clock(),
            None => ctx.now,
        };
        match describe_time(moment, tz_name) {
            Ok(text) => ToolOutput::ok(text),
            Err(err) => ToolOutput::err(err),
        }
    }
}

pub fn make_get_datetime_tool(
    default_timezone: impl Into<String>,
    clock: Option<ClockFn>,
) -> anyhow::Result<Arc<dyn ToolHandler>> {
    Ok(Arc::new(GetDatetimeTool::new(default_timezone, clock)?))
}
