//! Record a live model once into JSONL cassettes, replay it without an API key.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use agent_proto::{
    AssistantResult, Block, LlmRequest, Message, ModelClient, ModelError, ModelErrorKind,
    ReasoningEffort, Role, StreamSink,
};
use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const CASSETTE_FORMAT: u32 = 1;
pub const USER_TEXT_CHARS: usize = 300;
pub const CONTEXT_OPEN: &str = "<agent-context>";
pub const RERECORD: &str = "record the scenario again (agent chat --record)";

#[derive(Debug, Error)]
#[error("{0}")]
pub struct CassetteError(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamDeltaKind {
    Text,
    Thinking,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    #[serde(default = "default_format")]
    pub format: u32,
    #[serde(default)]
    pub recorded_at: String,
    #[serde(default)]
    pub model: String,
}

fn default_format() -> u32 {
    CASSETTE_FORMAT
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    pub user_text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestSummary {
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub user: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ReasoningEffort>,
}

impl RequestSummary {
    pub fn of(request: &LlmRequest) -> Self {
        let latest = latest_user_text(&request.messages);
        let user: String = latest.chars().take(USER_TEXT_CHARS).collect();
        Self {
            tools: request.tools.iter().map(|t| t.name.clone()).collect(),
            user,
            reasoning: request.reasoning,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordedError {
    pub kind: ModelErrorKind,
    #[serde(default)]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_s: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Call {
    #[serde(default)]
    pub request: RequestSummary,
    #[serde(default)]
    pub stream: Vec<(StreamDeltaKind, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<AssistantResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RecordedError>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum CassetteLine {
    Header(Header),
    Turn(Turn),
    Call(Call),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cassette {
    pub header: Header,
    pub turns: Vec<String>,
    pub calls: Vec<Call>,
}

impl Cassette {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, CassetteError> {
        let path = path.as_ref();
        let raw = fs::read_to_string(path)
            .map_err(|err| CassetteError(format!("failed to read {}: {err}", path.display())))?;
        let lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
        if lines.is_empty() {
            return Err(CassetteError(format!("{} is empty", path.display())));
        }
        let mut parsed = Vec::with_capacity(lines.len());
        for (idx, line) in lines.iter().enumerate() {
            let entry: CassetteLine = serde_json::from_str(line).map_err(|err| {
                CassetteError(format!(
                    "{}: invalid JSON on line {}: {err}",
                    path.display(),
                    idx + 1
                ))
            })?;
            parsed.push(entry);
        }
        let mut iter = parsed.into_iter();
        let header = match iter.next() {
            Some(CassetteLine::Header(h)) => h,
            _ => {
                return Err(CassetteError(format!(
                    "{} does not start with a header line",
                    path.display()
                )));
            }
        };
        if header.format != CASSETTE_FORMAT {
            return Err(CassetteError(format!(
                "{} has format {}; this code reads {CASSETTE_FORMAT}",
                path.display(),
                header.format
            )));
        }
        let mut turns = Vec::new();
        let mut calls = Vec::new();
        for item in iter {
            match item {
                CassetteLine::Turn(t) => turns.push(t.user_text),
                CassetteLine::Call(c) => calls.push(c),
                CassetteLine::Header(_) => {}
            }
        }
        for (index, call) in calls.iter().enumerate() {
            if call.result.is_some() == call.error.is_some() {
                return Err(CassetteError(format!(
                    "{}: call {} needs exactly one of result and error",
                    path.display(),
                    index + 1
                )));
            }
        }
        Ok(Self {
            header,
            turns,
            calls,
        })
    }
}

/// Writes a JSONL cassette line by line so an interrupted run still preserves completed calls.
pub struct CassetteWriter {
    pub path: PathBuf,
    write_lock: Mutex<()>,
}

impl CassetteWriter {
    pub fn new(path: impl Into<PathBuf>, model: impl Into<String>) -> Result<Self, CassetteError> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|err| {
                    CassetteError(format!(
                        "failed to create cassette directory {}: {err}",
                        parent.display()
                    ))
                })?;
            }
        }
        fs::write(&path, "").map_err(|err| {
            CassetteError(format!("failed to create {}: {err}", path.display()))
        })?;
        let writer = Self {
            path,
            write_lock: Mutex::new(()),
        };
        let stamp = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, false);
        writer.write_line(&CassetteLine::Header(Header {
            format: CASSETTE_FORMAT,
            recorded_at: stamp,
            model: model.into(),
        }))?;
        Ok(writer)
    }

    pub fn turn(&self, user_text: impl Into<String>) -> Result<(), CassetteError> {
        self.write_line(&CassetteLine::Turn(Turn {
            user_text: user_text.into(),
        }))
    }

    pub fn call(&self, call: &Call) -> Result<(), CassetteError> {
        self.write_line(&CassetteLine::Call(call.clone()))
    }

    fn write_line(&self, line: &CassetteLine) -> Result<(), CassetteError> {
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| CassetteError("CassetteWriter lock poisoned".to_string()))?;
        let json = serde_json::to_string(line)
            .map_err(|err| CassetteError(format!("failed to serialize cassette line: {err}")))?;
        let mut handle = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|err| {
                CassetteError(format!("failed to open {}: {err}", self.path.display()))
            })?;
        writeln!(handle, "{json}").map_err(|err| {
            CassetteError(format!("failed to write {}: {err}", self.path.display()))
        })
    }
}

struct TapSink<'a> {
    inner: Option<&'a dyn StreamSink>,
    deltas: Mutex<Vec<(StreamDeltaKind, String)>>,
}

impl<'a> TapSink<'a> {
    fn new(inner: Option<&'a dyn StreamSink>) -> Self {
        Self {
            inner,
            deltas: Mutex::new(Vec::new()),
        }
    }

    fn into_deltas(self) -> Vec<(StreamDeltaKind, String)> {
        self.deltas.into_inner().unwrap_or_default()
    }
}

impl StreamSink for TapSink<'_> {
    fn text(&self, delta: &str) {
        if let Ok(mut list) = self.deltas.lock() {
            list.push((StreamDeltaKind::Text, delta.to_string()));
        }
        if let Some(sink) = self.inner {
            sink.text(delta);
        }
    }

    fn thinking(&self, delta: &str) {
        if let Ok(mut list) = self.deltas.lock() {
            list.push((StreamDeltaKind::Thinking, delta.to_string()));
        }
        if let Some(sink) = self.inner {
            sink.thinking(delta);
        }
    }
}

pub struct RecordingModel {
    inner: Arc<dyn ModelClient>,
    writer: Arc<CassetteWriter>,
}

impl RecordingModel {
    pub fn new(inner: Arc<dyn ModelClient>, writer: Arc<CassetteWriter>) -> Self {
        Self { inner, writer }
    }
}

#[async_trait]
impl ModelClient for RecordingModel {
    async fn complete(
        &self,
        request: &LlmRequest,
        sink: Option<&dyn StreamSink>,
    ) -> Result<AssistantResult, ModelError> {
        let tap = TapSink::new(sink);
        let summary = RequestSummary::of(request);
        match self.inner.complete(request, Some(&tap)).await {
            Ok(result) => {
                let call = Call {
                    request: summary,
                    stream: tap.into_deltas(),
                    result: Some(result.clone()),
                    error: None,
                };
                if let Err(err) = self.writer.call(&call) {
                    tracing::warn!(error = %err, "failed to record cassette call");
                }
                Ok(result)
            }
            Err(err) => {
                let recorded = RecordedError {
                    kind: err.kind,
                    message: err.message.clone(),
                    retry_after_s: err.retry_after_s,
                };
                let call = Call {
                    request: summary,
                    stream: tap.into_deltas(),
                    result: None,
                    error: Some(recorded),
                };
                if let Err(write_err) = self.writer.call(&call) {
                    tracing::warn!(error = %write_err, "failed to record cassette error");
                }
                Err(err)
            }
        }
    }
}

pub struct ReplayModel {
    calls: Vec<Call>,
    strict: bool,
    used: AtomicUsize,
}

impl ReplayModel {
    pub fn new(cassette: Cassette, strict: bool) -> Self {
        Self {
            calls: cassette.calls,
            strict,
            used: AtomicUsize::new(0),
        }
    }

    pub fn used(&self) -> usize {
        self.used.load(Ordering::SeqCst)
    }

    pub fn assert_consumed(&self) -> Result<(), CassetteError> {
        let used = self.used();
        if used < self.calls.len() {
            let left = self.calls.len() - used;
            return Err(CassetteError(format!(
                "{left} recorded model call(s) were never made; {RERECORD}"
            )));
        }
        Ok(())
    }
}

#[async_trait]
impl ModelClient for ReplayModel {
    async fn complete(
        &self,
        request: &LlmRequest,
        sink: Option<&dyn StreamSink>,
    ) -> Result<AssistantResult, ModelError> {
        let idx = self.used.fetch_add(1, Ordering::SeqCst);
        if idx >= self.calls.len() {
            return Err(ModelError::new(
                ModelErrorKind::Unknown,
                format!(
                    "the model was called {} times, the cassette has {}; {RERECORD}",
                    idx + 1,
                    self.calls.len()
                ),
            ));
        }
        let call = &self.calls[idx];
        let number = idx + 1;
        if self.strict {
            check_summary(number, &call.request, &RequestSummary::of(request))
                .map_err(|err| ModelError::new(ModelErrorKind::Unknown, err.0))?;
        }
        if let Some(sink) = sink {
            for (kind, delta) in &call.stream {
                match kind {
                    StreamDeltaKind::Text => sink.text(delta),
                    StreamDeltaKind::Thinking => sink.thinking(delta),
                }
            }
        }
        if let Some(err) = &call.error {
            return Err(
                ModelError::new(err.kind, err.message.clone()).with_retry_after(err.retry_after_s),
            );
        }
        call.result.clone().ok_or_else(|| {
            ModelError::new(
                ModelErrorKind::Unknown,
                format!("call {number} has neither a result nor an error"),
            )
        })
    }
}

fn check_summary(
    number: usize,
    recorded: &RequestSummary,
    live: &RequestSummary,
) -> Result<(), CassetteError> {
    if recorded.tools != live.tools {
        return Err(CassetteError(format!(
            "call {number}: tools was {:?} when recorded, now {:?}; {RERECORD}",
            recorded.tools, live.tools
        )));
    }
    if recorded.user != live.user {
        return Err(CassetteError(format!(
            "call {number}: user was {:?} when recorded, now {:?}; {RERECORD}",
            recorded.user, live.user
        )));
    }
    if recorded.reasoning != live.reasoning {
        return Err(CassetteError(format!(
            "call {number}: reasoning was {:?} when recorded, now {:?}; {RERECORD}",
            recorded.reasoning, live.reasoning
        )));
    }
    Ok(())
}

fn latest_user_text(messages: &[Message]) -> &str {
    for message in messages.iter().rev() {
        if message.role != Role::User {
            continue;
        }
        if let Some(Block::Text { text }) = message.blocks.first() {
            if !text.trim_start().starts_with(CONTEXT_OPEN) {
                return text.as_str();
            }
        }
    }
    ""
}
