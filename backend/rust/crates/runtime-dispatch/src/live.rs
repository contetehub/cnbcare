//! Live agent runtime snapshot, active turn tracker, and SSE `TurnObserver`
//! streamer for `/v1/chat/stream`.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use agent_proto::{
    IngressRow, LoopConfig, PromptEnv, RoleEntry, RoleTable, TurnGraphSpec, TurnObserver,
};
use axum::response::sse::Event as AxumSseEvent;
use chrono::{DateTime, Utc};
use futures::Stream;
use runtime_store::{Profile, TokenBudget};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::ingress::{extract_reply, is_finished, TurnReply, STATUS_DONE};

pub const DEFAULT_HEARTBEAT_S: f64 = 15.0;

// ============================================================================
// LiveAgent (rebuilt snapshot whenever plugins or agent settings change)
// ============================================================================

/// Resolved runtime parameters for the next turn of an agent.
#[derive(Clone)]
pub struct LiveAgentSnapshot {
    pub agent_name: String,
    pub timezone: String,
    pub failure_reply: String,
    pub env: PromptEnv,
    pub section_names: Vec<String>,
    pub loop_config: LoopConfig,
    pub allowed_tools: Option<Vec<String>>,
    pub turn_graph: Option<Arc<TurnGraphSpec>>,
    pub budget: TokenBudget,
    /// Nhân sự ảo đã kiểm; `None` hoặc rỗng = chế độ cũ.
    pub roles: Option<Arc<RoleTable>>,
}

/// Những gì một lượt dùng, sau khi code chọn nhân sự theo (kênh, lượt chủ động) (L4: model không chọn).
pub struct TurnSetup {
    pub role: Option<String>,
    pub env: PromptEnv,
    pub allowed_tools: Option<Vec<String>>,
    pub turn_graph: Option<Arc<TurnGraphSpec>>,
    pub extra_instructions: Vec<String>,
}

impl LiveAgentSnapshot {
    pub fn from_profile(profile: &Profile) -> Self {
        let allowed_tools = if profile.agent.tools.is_empty() {
            None
        } else {
            Some(profile.agent.tools.clone())
        };
        Self {
            agent_name: profile.agent.name.clone(),
            timezone: profile.agent.timezone.clone(),
            failure_reply: profile.agent.failure_reply.clone(),
            env: profile.prompt_env(),
            section_names: profile.prompt.sections.clone(),
            loop_config: profile.loop_config(None),
            allowed_tools,
            turn_graph: None,
            budget: TokenBudget::default(),
            roles: None,
        }
    }

    /// Lời nhắc phiên của nhân sự trả lời: công cụ lọc giữ thứ tự, `prompt` nối vào persona.
    fn customer_env(&self, r: &RoleEntry) -> PromptEnv {
        let mut env = self.env.clone();
        env.tool_names.retain(|t| r.spec.tools.contains(t));
        if !r.spec.prompt.is_empty() {
            env.persona = format!("{}\n\n{}", env.persona, r.spec.prompt);
        }
        env
    }

    pub fn for_turn(&self, channel: &str, proactive: bool) -> TurnSetup {
        let table = self.roles.as_deref().filter(|t| !t.is_empty());
        let Some(r) = table.and_then(|t| t.pick(channel, proactive)) else {
            return TurnSetup {
                role: None,
                env: self.env.clone(),
                allowed_tools: self.allowed_tools.clone(),
                turn_graph: self.turn_graph.clone(),
                extra_instructions: Vec::new(),
            };
        };
        if !proactive {
            return TurnSetup {
                role: Some(r.plugin.clone()),
                env: self.customer_env(r),
                allowed_tools: Some(r.spec.tools.clone()),
                turn_graph: if r.spec.turn_graph { self.turn_graph.clone() } else { None },
                extra_instructions: Vec::new(),
            };
        }
        // H9: mượn env của nhân sự trả lời cùng kênh để lời nhắc phiên không đổi vân tay.
        let env = table
            .and_then(|t| t.pick(channel, false))
            .map_or_else(|| self.env.clone(), |c| self.customer_env(c));
        TurnSetup {
            role: Some(r.plugin.clone()),
            env,
            allowed_tools: Some(r.spec.tools.clone()),
            turn_graph: None,
            extra_instructions: if r.spec.prompt.is_empty() { Vec::new() } else { vec![r.spec.prompt.clone()] },
        }
    }

    pub fn with_turn_graph(mut self, graph: Option<Arc<TurnGraphSpec>>) -> Self {
        self.turn_graph = graph;
        self
    }

    pub fn with_budget(mut self, budget: TokenBudget) -> Self {
        self.budget = budget;
        self
    }

    pub fn with_allowed_tools(mut self, allowed_tools: Option<Vec<String>>) -> Self {
        self.allowed_tools = allowed_tools;
        self
    }
}

pub type SnapshotBuilder = Arc<dyn Fn() -> LiveAgentSnapshot + Send + Sync>;
pub type VersionSource = Arc<dyn Fn() -> i64 + Send + Sync>;

struct LiveAgentState {
    built_version: i64,
    snapshot: LiveAgentSnapshot,
}

/// Holds the current agent configuration and lazily rebuilds it whenever the plugin host
/// or agent settings bump the version (or `rebuild()` is called).
#[derive(Clone)]
pub struct LiveAgent {
    builder: SnapshotBuilder,
    version_source: Option<VersionSource>,
    manual_version: Arc<AtomicI64>,
    state: Arc<RwLock<LiveAgentState>>,
}

impl LiveAgent {
    pub fn from_snapshot(snapshot: LiveAgentSnapshot) -> Self {
        let initial = snapshot.clone();
        Self {
            builder: Arc::new(move || snapshot.clone()),
            version_source: None,
            manual_version: Arc::new(AtomicI64::new(0)),
            state: Arc::new(RwLock::new(LiveAgentState {
                built_version: 0,
                snapshot: initial,
            })),
        }
    }

    pub fn from_profile(profile: &Profile) -> Self {
        Self::from_snapshot(LiveAgentSnapshot::from_profile(profile))
    }

    pub fn with_builder(builder: SnapshotBuilder, version_source: Option<VersionSource>) -> Self {
        let initial_ver = version_source.as_ref().map_or(0, |f| f());
        let snapshot = builder();
        Self {
            builder,
            version_source,
            manual_version: Arc::new(AtomicI64::new(initial_ver)),
            state: Arc::new(RwLock::new(LiveAgentState {
                built_version: initial_ver,
                snapshot,
            })),
        }
    }

    fn desired_version(&self) -> i64 {
        let manual = self.manual_version.load(Ordering::Acquire);
        match &self.version_source {
            Some(src) => src().wrapping_add(manual),
            None => manual,
        }
    }

    /// Returns the up-to-date snapshot, rebuilding if the version changed since last read.
    pub fn current(&self) -> LiveAgentSnapshot {
        let target = self.desired_version();
        if let Ok(guard) = self.state.read() {
            if guard.built_version == target {
                return guard.snapshot.clone();
            }
        }
        let rebuilt = (self.builder)();
        if let Ok(mut guard) = self.state.write() {
            guard.built_version = target;
            guard.snapshot = rebuilt.clone();
        }
        rebuilt
    }

    /// Forces the next `current()` call to rebuild the snapshot (e.g. settings changed).
    pub fn rebuild(&self) {
        self.manual_version.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut guard) = self.state.write() {
            guard.built_version = i64::MIN;
        }
    }

    /// Replaces the stored snapshot immediately (for static/embedded updates).
    pub fn replace_snapshot(&self, snapshot: LiveAgentSnapshot) {
        let next = self.manual_version.fetch_add(1, Ordering::AcqRel) + 1;
        if let Ok(mut guard) = self.state.write() {
            guard.built_version = next;
            guard.snapshot = snapshot;
        }
    }
}

// ============================================================================
// LiveTurnTracker (in-flight turns status for dashboard / observability)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveTurnInfo {
    pub ingress_id: i64,
    pub session_id: String,
    pub channel: String,
    pub conversation_id: String,
    pub user_id: String,
    pub proactive: bool,
    pub started_at: DateTime<Utc>,
    pub stage: String,
}

/// Tracks currently running turns across sessions in this process.
#[derive(Default, Clone)]
pub struct LiveTurnTracker {
    active: Arc<RwLock<BTreeMap<i64, ActiveTurnInfo>>>,
}

impl LiveTurnTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn begin(&self, info: ActiveTurnInfo) {
        if let Ok(mut guard) = self.active.write() {
            guard.insert(info.ingress_id, info);
        }
    }

    pub fn set_stage(&self, ingress_id: i64, stage: impl Into<String>) {
        if let Ok(mut guard) = self.active.write() {
            if let Some(info) = guard.get_mut(&ingress_id) {
                info.stage = stage.into();
            }
        }
    }

    pub fn finish(&self, ingress_id: i64) {
        if let Ok(mut guard) = self.active.write() {
            guard.remove(&ingress_id);
        }
    }

    pub fn list(&self) -> Vec<ActiveTurnInfo> {
        self.active
            .read()
            .map(|guard| guard.values().cloned().collect())
            .unwrap_or_default()
    }

    pub fn count(&self) -> usize {
        self.active.read().map(|g| g.len()).unwrap_or(0)
    }
}

// ============================================================================
// SSE StreamObserver (implements `agent_proto::TurnObserver`)
// ============================================================================

/// Wire events pushed over `/v1/chat/stream`. Only tool names reach the client — never
/// reasoning contents, tool arguments, or tool outputs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum StreamEvent {
    Accepted {
        ingress_id: i64,
        session_id: String,
        duplicate: bool,
    },
    Text {
        delta: String,
    },
    Thinking,
    ToolCall {
        name: String,
    },
    ToolResult {
        name: String,
        is_error: bool,
    },
    Retry {
        error_kind: String,
    },
    Done {
        ingress_id: i64,
        reply: TurnReply,
    },
    Error {
        ingress_id: i64,
        kind: String,
    },
}

impl StreamEvent {
    pub fn event_name(&self) -> &'static str {
        match self {
            Self::Accepted { .. } => "accepted",
            Self::Text { .. } => "text",
            Self::Thinking => "thinking",
            Self::ToolCall { .. } => "tool_call",
            Self::ToolResult { .. } => "tool_result",
            Self::Retry { .. } => "retry",
            Self::Done { .. } => "done",
            Self::Error { .. } => "error",
        }
    }

    pub fn payload_json(&self) -> Value {
        match self {
            Self::Accepted {
                ingress_id,
                session_id,
                duplicate,
            } => json!({
                "ingress_id": ingress_id,
                "session_id": session_id,
                "duplicate": duplicate,
            }),
            Self::Text { delta } => json!({ "delta": delta }),
            Self::Thinking => json!({}),
            Self::ToolCall { name } => json!({ "name": name }),
            Self::ToolResult { name, is_error } => json!({
                "name": name,
                "is_error": is_error,
            }),
            Self::Retry { error_kind } => json!({ "error_kind": error_kind }),
            Self::Done { ingress_id, reply } => json!({
                "ingress_id": ingress_id,
                "turn_id": reply.turn_id,
                "text": reply.text,
                "stop": reply.stop,
                "steps": reply.steps,
                "usage": reply.usage,
            }),
            Self::Error { ingress_id, kind } => json!({
                "ingress_id": ingress_id,
                "kind": kind,
            }),
        }
    }

    /// Formats as a standard SSE frame (`event: ...\ndata: ...\n\n`).
    pub fn to_sse_frame(&self) -> String {
        let data = serde_json::to_string(&self.payload_json()).unwrap_or_else(|_| "{}".to_string());
        format!("event: {}\ndata: {}\n\n", self.event_name(), data)
    }

    /// Converts into an `axum::response::sse::Event`.
    pub fn to_axum_event(&self) -> AxumSseEvent {
        let data = serde_json::to_string(&self.payload_json()).unwrap_or_else(|_| "{}".to_string());
        AxumSseEvent::default()
            .event(self.event_name())
            .data(data)
    }
}

pub struct StreamReceiver {
    rx: mpsc::UnboundedReceiver<Option<StreamEvent>>,
}

impl StreamReceiver {
    pub async fn recv(&mut self) -> Option<Option<StreamEvent>> {
        self.rx.recv().await
    }
}

/// Turns one agent run into live SSE events.
/// Implements `agent_proto::TurnObserver`.
pub struct StreamObserver {
    tx: mpsc::UnboundedSender<Option<StreamEvent>>,
    thinking: AtomicBool,
    closed: AtomicBool,
}

impl StreamObserver {
    pub fn channel() -> (Arc<Self>, StreamReceiver) {
        let (tx, rx) = mpsc::unbounded_channel();
        let observer = Arc::new(Self {
            tx,
            thinking: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        });
        (observer, StreamReceiver { rx })
    }

    pub fn push(&self, event: StreamEvent) {
        if !self.closed.load(Ordering::Acquire) {
            let _ = self.tx.send(Some(event));
        }
    }

    pub fn close(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            let _ = self.tx.send(None);
        }
    }
}

impl TurnObserver for StreamObserver {
    fn text(&self, delta: &str) {
        self.push(StreamEvent::Text {
            delta: delta.to_string(),
        });
    }

    fn thinking(&self, _delta: &str) {
        if !self.thinking.swap(true, Ordering::AcqRel) {
            self.push(StreamEvent::Thinking);
        }
    }

    fn tool_start(&self, name: &str, _args: &Value) {
        self.thinking.store(false, Ordering::Release);
        self.push(StreamEvent::ToolCall {
            name: name.to_string(),
        });
    }

    fn tool_end(&self, name: &str, is_error: bool) {
        self.push(StreamEvent::ToolResult {
            name: name.to_string(),
            is_error,
        });
    }

    fn retry(&self, reason: &str) {
        self.thinking.store(false, Ordering::Release);
        self.push(StreamEvent::Retry {
            error_kind: reason.to_string(),
        });
    }
}

/// Helper trait so `chat_sse_stream` can refresh an ingress record and unwatch on drop.
#[async_trait::async_trait]
pub trait StreamWatcher: Send + Sync + 'static {
    async fn poll_record(&self, ingress_id: i64) -> Option<IngressRow>;
    fn unwatch(&self, ingress_id: i64);
}

struct UnwatchOnDrop<W: StreamWatcher> {
    watcher: Arc<W>,
    ingress_id: i64,
}

impl<W: StreamWatcher> Drop for UnwatchOnDrop<W> {
    fn drop(&mut self) {
        self.watcher.unwatch(self.ingress_id);
    }
}

/// Produces an Axum SSE `Stream` for `/v1/chat/stream`:
/// emits `accepted`, streams live turn events with `: ping` heartbeats every `heartbeat_s`,
/// and finishes with `done` or `error`. Disconnecting the client never cancels the turn.
pub fn build_chat_sse_stream<W: StreamWatcher>(
    watcher: Arc<W>,
    mut receiver: StreamReceiver,
    initial_record: IngressRow,
    duplicate: bool,
    heartbeat_s: f64,
) -> Pin<Box<dyn Stream<Item = Result<AxumSseEvent, Infallible>> + Send>> {
    let heartbeat = Duration::from_secs_f64(heartbeat_s.max(0.5));
    let ingress_id = initial_record.id;
    let (out_tx, mut out_rx) = mpsc::channel::<AxumSseEvent>(64);

    tokio::spawn(async move {
        let _guard = UnwatchOnDrop {
            watcher: Arc::clone(&watcher),
            ingress_id,
        };

        let accepted = StreamEvent::Accepted {
            ingress_id: initial_record.id,
            session_id: initial_record.session_id.clone(),
            duplicate,
        };
        if out_tx.send(accepted.to_axum_event()).await.is_err() {
            return;
        }

        let mut record = initial_record;
        while !is_finished(&record) {
            match tokio::time::timeout(heartbeat, receiver.recv()).await {
                Err(_) => {
                    if out_tx
                        .send(AxumSseEvent::default().comment("ping"))
                        .await
                        .is_err()
                    {
                        return;
                    }
                    if let Some(fresh) = watcher.poll_record(ingress_id).await {
                        record = fresh;
                    }
                }
                Ok(Some(Some(event))) => {
                    if out_tx.send(event.to_axum_event()).await.is_err() {
                        return;
                    }
                }
                Ok(Some(None)) | Ok(None) => {
                    if let Some(fresh) = watcher.poll_record(ingress_id).await {
                        record = fresh;
                    }
                    break;
                }
            }
        }

        let final_event = if record.status == STATUS_DONE {
            if let Some(reply) = extract_reply(&record) {
                StreamEvent::Done {
                    ingress_id: record.id,
                    reply,
                }
            } else {
                StreamEvent::Error {
                    ingress_id: record.id,
                    kind: record
                        .error_kind
                        .clone()
                        .unwrap_or_else(|| "unknown".to_string()),
                }
            }
        } else {
            StreamEvent::Error {
                ingress_id: record.id,
                kind: record
                    .error_kind
                    .clone()
                    .unwrap_or_else(|| "unknown".to_string()),
            }
        };

        let _ = out_tx.send(final_event.to_axum_event()).await;
    });

    Box::pin(futures::stream::poll_fn(move |cx| {
        out_rx.poll_recv(cx).map(|opt| opt.map(Ok))
    }))
}
