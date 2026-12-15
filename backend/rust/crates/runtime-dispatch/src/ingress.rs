//! Durable inbound queue helpers, typed ingress/delivery states, in-memory ingress store,
//! and per-session async lock abstraction (`ingress.py` port).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_proto::{InboundMessage, IngressRow, IngressStorePort, TurnResult, Usage, PROACTIVE};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use runtime_store::{PostgresIngressStore, PostgresSessionLocks, SessionBusyError, SessionLockGuard};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{Mutex, OwnedMutexGuard};

pub const MAX_DELIVERY_ERROR: usize = 1000;

pub const STATUS_QUEUED: &str = "queued";
pub const STATUS_PROCESSING: &str = "processing";
pub const STATUS_DONE: &str = "done";
pub const STATUS_FAILED: &str = "failed";
pub const STATUS_DEAD: &str = "dead";

pub const DELIVERY_PENDING: &str = "pending";
pub const DELIVERY_SENDING: &str = "sending";
pub const DELIVERY_SENT: &str = "sent";
pub const DELIVERY_FAILED: &str = "failed";
pub const DELIVERY_SKIPPED: &str = "skipped";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IngressStatus {
    Queued,
    Processing,
    Done,
    Failed,
    Dead,
}

impl IngressStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Queued => STATUS_QUEUED,
            Self::Processing => STATUS_PROCESSING,
            Self::Done => STATUS_DONE,
            Self::Failed => STATUS_FAILED,
            Self::Dead => STATUS_DEAD,
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            STATUS_QUEUED => Some(Self::Queued),
            STATUS_PROCESSING => Some(Self::Processing),
            STATUS_DONE => Some(Self::Done),
            STATUS_FAILED => Some(Self::Failed),
            STATUS_DEAD => Some(Self::Dead),
            _ => None,
        }
    }

    pub fn is_finished(&self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Dead)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStatus {
    Pending,
    Sending,
    Sent,
    Failed,
    Skipped,
}

impl DeliveryStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => DELIVERY_PENDING,
            Self::Sending => DELIVERY_SENDING,
            Self::Sent => DELIVERY_SENT,
            Self::Failed => DELIVERY_FAILED,
            Self::Skipped => DELIVERY_SKIPPED,
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            DELIVERY_PENDING => Some(Self::Pending),
            DELIVERY_SENDING => Some(Self::Sending),
            DELIVERY_SENT => Some(Self::Sent),
            DELIVERY_FAILED => Some(Self::Failed),
            DELIVERY_SKIPPED => Some(Self::Skipped),
            _ => None,
        }
    }

    pub fn is_open(&self) -> bool {
        matches!(self, Self::Pending | Self::Sending)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryOutcome {
    Sent,
    Failed,
    Skipped,
}

impl DeliveryOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Sent => DELIVERY_SENT,
            Self::Failed => DELIVERY_FAILED,
            Self::Skipped => DELIVERY_SKIPPED,
        }
    }
}

/// Persisted reply payload stored in `agent_rt.agent_ingress.reply` (JSON-compatible with Python).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnReply {
    pub turn_id: String,
    pub text: String,
    pub stop: String,
    pub steps: i32,
    pub usage: Usage,
}

impl TurnReply {
    pub fn from_result(result: &TurnResult) -> Self {
        Self {
            turn_id: result.trace.turn_id.clone(),
            text: result.text.clone(),
            stop: result.trace.stop.to_string(),
            steps: result.trace.steps,
            usage: result.trace.usage.clone(),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "turn_id": self.turn_id,
            "text": self.text,
            "stop": self.stop,
            "steps": self.steps,
            "usage": self.usage,
        })
    }

    pub fn from_json(value: &Value) -> anyhow::Result<Self> {
        Ok(serde_json::from_value(value.clone())?)
    }
}

pub fn is_finished(row: &IngressRow) -> bool {
    matches!(
        row.status.as_str(),
        STATUS_DONE | STATUS_FAILED | STATUS_DEAD
    )
}

pub fn is_open_delivery(delivery: Option<&str>) -> bool {
    matches!(delivery, Some(DELIVERY_PENDING) | Some(DELIVERY_SENDING))
}

pub fn extract_metadata_map(value: &Value) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Value::Object(map) = value {
        for (k, v) in map {
            match v {
                Value::String(s) => {
                    out.insert(k.clone(), s.clone());
                }
                Value::Null => {}
                other => {
                    out.insert(k.clone(), other.to_string());
                }
            }
        }
    }
    out
}

pub fn is_proactive(row: &IngressRow) -> bool {
    row.metadata
        .get(PROACTIVE)
        .and_then(Value::as_str)
        .is_some_and(|v| v == "1")
}

pub fn is_proactive_metadata(metadata: &BTreeMap<String, String>) -> bool {
    metadata.get(PROACTIVE).is_some_and(|v| v == "1")
}

pub fn extract_reply(row: &IngressRow) -> Option<TurnReply> {
    row.reply.as_ref().and_then(|v| TurnReply::from_json(v).ok())
}

/// Removes NUL bytes because PostgreSQL `text` and `jsonb` reject `\0`.
pub fn strip_nul(inbound: &InboundMessage) -> InboundMessage {
    let clean = |s: &str| s.replace('\0', "");
    let mut metadata = BTreeMap::new();
    for (k, v) in &inbound.metadata {
        metadata.insert(clean(k), clean(v));
    }
    InboundMessage {
        channel: clean(&inbound.channel),
        conversation_id: clean(&inbound.conversation_id),
        user_id: clean(&inbound.user_id),
        message_id: clean(&inbound.message_id),
        text: clean(&inbound.text),
        metadata,
        trusted: inbound.trusted.clone(),
    }
}

fn clip_error(error: &str) -> String {
    error.chars().take(MAX_DELIVERY_ERROR).collect()
}

// ============================================================================
// Per-session lock abstraction (in-process & PostgreSQL advisory locks)
// ============================================================================

type MemLockMap = std::sync::Mutex<HashMap<(String, String), (Arc<Mutex<()>>, usize)>>;

pub struct InMemoryLockGuard {
    _guard: OwnedMutexGuard<()>,
    key: (String, String),
    table: Arc<MemLockMap>,
}

impl Drop for InMemoryLockGuard {
    fn drop(&mut self) {
        cleanup_mem_lock(&self.table, &self.key);
    }
}

/// Held session lock; callers should call `release().await` before dropping so PostgreSQL
/// advisory locks are explicitly unlocked immediately.
pub enum HeldSessionLock {
    InMemory(InMemoryLockGuard),
    Postgres { guard: Option<SessionLockGuard> },
}

impl HeldSessionLock {
    pub async fn release(self) -> anyhow::Result<()> {
        match self {
            Self::InMemory(guard) => {
                drop(guard);
                Ok(())
            }
            Self::Postgres { mut guard } => {
                if let Some(g) = guard.take() {
                    g.release().await?;
                }
                Ok(())
            }
        }
    }
}

fn cleanup_mem_lock(table: &MemLockMap, key: &(String, String)) {
    if let Ok(mut map) = table.lock() {
        if let Some((_, users)) = map.get_mut(key) {
            if *users <= 1 {
                map.remove(key);
            } else {
                *users -= 1;
            }
        }
    }
}

#[async_trait]
pub trait SessionLockProvider: Send + Sync {
    /// Holds the session's run lock; returns `SessionBusyError` if not acquired within `timeout`
    /// (`None` waits indefinitely; `Some(Duration::ZERO)` tries once).
    async fn acquire(
        &self,
        tenant_id: &str,
        session_id: &str,
        timeout: Option<Duration>,
    ) -> anyhow::Result<HeldSessionLock>;
}

/// One tokio `Mutex` per `(tenant_id, session_id)`, dropped once no waiter or holder remains.
#[derive(Default, Clone)]
pub struct InMemorySessionLocks {
    locks: Arc<MemLockMap>,
}

impl InMemorySessionLocks {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl SessionLockProvider for InMemorySessionLocks {
    async fn acquire(
        &self,
        tenant_id: &str,
        session_id: &str,
        timeout: Option<Duration>,
    ) -> anyhow::Result<HeldSessionLock> {
        let key = (tenant_id.to_string(), session_id.to_string());
        let lock = {
            let mut map = self.locks.lock().expect("session locks poisoned");
            let entry = map
                .entry(key.clone())
                .or_insert_with(|| (Arc::new(Mutex::new(())), 0));
            entry.1 += 1;
            Arc::clone(&entry.0)
        };

        let acquired = match timeout {
            Some(dur) if dur.is_zero() => match lock.try_lock_owned() {
                Ok(guard) => Ok(guard),
                Err(_) => Err(SessionBusyError {
                    session_id: session_id.to_string(),
                }
                .into()),
            },
            Some(dur) => match tokio::time::timeout(dur, lock.lock_owned()).await {
                Ok(guard) => Ok(guard),
                Err(_) => Err(SessionBusyError {
                    session_id: session_id.to_string(),
                }
                .into()),
            },
            None => Ok(lock.lock_owned().await),
        };

        match acquired {
            Ok(guard) => Ok(HeldSessionLock::InMemory(InMemoryLockGuard {
                _guard: guard,
                key,
                table: Arc::clone(&self.locks),
            })),
            Err(err) => {
                cleanup_mem_lock(&self.locks, &key);
                Err(err)
            }
        }
    }
}

/// Adapts `runtime_store::PostgresSessionLocks` to `SessionLockProvider`.
#[derive(Clone)]
pub struct PostgresSessionLockAdapter {
    inner: PostgresSessionLocks,
}

impl PostgresSessionLockAdapter {
    pub fn new(inner: PostgresSessionLocks) -> Self {
        Self { inner }
    }
}

#[async_trait]
impl SessionLockProvider for PostgresSessionLockAdapter {
    async fn acquire(
        &self,
        tenant_id: &str,
        session_id: &str,
        timeout: Option<Duration>,
    ) -> anyhow::Result<HeldSessionLock> {
        let guard = self.inner.acquire(tenant_id, session_id, timeout).await?;
        Ok(HeldSessionLock::Postgres { guard: Some(guard) })
    }
}

// ============================================================================
// Extended Ingress Store Operations (bridges `IngressStorePort` & `PostgresIngressStore`)
// ============================================================================

/// Unified backend used by `Dispatcher` and `ChannelHub` so they work seamlessly with
/// `PostgresIngressStore`, `InMemoryIngressStore`, or any custom `Arc<dyn IngressStorePort>`.
#[derive(Clone)]
pub enum IngressBackend {
    Postgres(Arc<PostgresIngressStore>),
    InMemory(Arc<InMemoryIngressStore>),
    Port(Arc<dyn IngressStorePort>),
}

impl IngressBackend {
    pub fn from_port(port: Arc<dyn IngressStorePort>) -> Self {
        Self::Port(port)
    }

    pub fn from_postgres(store: Arc<PostgresIngressStore>) -> Self {
        Self::Postgres(store)
    }

    pub fn from_in_memory(store: Arc<InMemoryIngressStore>) -> Self {
        Self::InMemory(store)
    }

    pub fn as_port(&self) -> Arc<dyn IngressStorePort> {
        match self {
            Self::Postgres(s) => s.clone(),
            Self::InMemory(s) => s.clone(),
            Self::Port(p) => p.clone(),
        }
    }

    pub async fn current_epoch(
        &self,
        tenant_id: &str,
        agent: &str,
        channel: &str,
        conversation_id: &str,
    ) -> anyhow::Result<i32> {
        match self {
            Self::Postgres(s) => {
                s.current_epoch(tenant_id, agent, channel, conversation_id)
                    .await
            }
            Self::InMemory(s) => {
                s.current_epoch(tenant_id, agent, channel, conversation_id)
                    .await
            }
            Self::Port(p) => {
                p.current_epoch(tenant_id, agent, channel, conversation_id)
                    .await
            }
        }
    }

    pub async fn reset_conversation(
        &self,
        tenant_id: &str,
        agent: &str,
        channel: &str,
        conversation_id: &str,
    ) -> anyhow::Result<i32> {
        match self {
            Self::Postgres(s) => {
                s.reset_conversation(tenant_id, agent, channel, conversation_id)
                    .await
            }
            Self::InMemory(s) => {
                s.reset_conversation(tenant_id, agent, channel, conversation_id)
                    .await
            }
            Self::Port(p) => {
                p.reset_conversation(tenant_id, agent, channel, conversation_id)
                    .await
            }
        }
    }

    pub async fn accept(
        &self,
        tenant_id: &str,
        agent: &str,
        session_id: &str,
        msg: &InboundMessage,
        deliver: bool,
    ) -> anyhow::Result<Option<(IngressRow, bool)>> {
        match self {
            Self::Postgres(s) => Ok(Some(
                s.accept(tenant_id, agent, session_id, msg, deliver).await?,
            )),
            Self::InMemory(s) => Ok(Some(
                s.accept(tenant_id, agent, session_id, msg, deliver).await?,
            )),
            Self::Port(p) => {
                let inserted = p.enqueue(tenant_id, agent, session_id, msg).await?;
                match inserted {
                    Some(mut row) => {
                        if deliver {
                            p.update_delivery(row.id, DELIVERY_PENDING, 0, 0, None, None)
                                .await?;
                            row.delivery = Some(DELIVERY_PENDING.to_string());
                        }
                        Ok(Some((row, true)))
                    }
                    None => Ok(None),
                }
            }
        }
    }

    pub async fn get(&self, id: i64) -> anyhow::Result<Option<IngressRow>> {
        match self {
            Self::Postgres(s) => s.get(id).await,
            Self::InMemory(s) => s.get(id).await,
            Self::Port(p) => p.get(id).await,
        }
    }

    pub async fn next_queued(
        &self,
        tenant_id: &str,
        agent: &str,
        session_id: &str,
    ) -> anyhow::Result<Option<IngressRow>> {
        match self {
            Self::Postgres(s) => s.next_queued(tenant_id, agent, session_id).await,
            Self::InMemory(s) => s.next_queued(tenant_id, agent, session_id).await,
            Self::Port(_) => Ok(None),
        }
    }

    pub async fn queued_in_session(
        &self,
        tenant_id: &str,
        agent: &str,
        session_id: &str,
        limit: i64,
    ) -> anyhow::Result<Vec<IngressRow>> {
        match self {
            Self::Postgres(s) => {
                s.queued_in_session(tenant_id, agent, session_id, limit)
                    .await
            }
            Self::InMemory(s) => {
                s.queued_in_session(tenant_id, agent, session_id, limit)
                    .await
            }
            Self::Port(_) => Ok(Vec::new()),
        }
    }

    pub async fn claim(&self, id: i64) -> anyhow::Result<Option<IngressRow>> {
        match self {
            Self::Postgres(s) => s.claim(id).await,
            Self::InMemory(s) => s.claim(id).await,
            Self::Port(_) => Ok(None),
        }
    }

    pub async fn claim_pending(
        &self,
        tenant_id: &str,
        agent: &str,
        session_id: &str,
    ) -> anyhow::Result<Vec<IngressRow>> {
        match self {
            Self::Postgres(s) => s.claim_pending(tenant_id, agent, session_id).await,
            Self::InMemory(s) => s.claim_pending(tenant_id, agent, session_id).await,
            Self::Port(p) => p.claim_pending(tenant_id, agent, session_id).await,
        }
    }

    pub async fn mark_done(
        &self,
        ids: &[i64],
        reply: Option<&Value>,
        delivery: Option<&str>,
    ) -> anyhow::Result<()> {
        match self {
            Self::Postgres(s) => s.mark_done(ids, reply, delivery).await,
            Self::InMemory(s) => s.mark_done(ids, reply, delivery).await,
            Self::Port(p) => p.mark_done(ids, reply, delivery).await,
        }
    }

    pub async fn mark_failed(&self, ids: &[i64], error_kind: &str) -> anyhow::Result<()> {
        match self {
            Self::Postgres(s) => s.mark_failed(ids, error_kind).await,
            Self::InMemory(s) => s.mark_failed(ids, error_kind).await,
            Self::Port(p) => p.mark_failed(ids, error_kind).await,
        }
    }

    pub async fn processing(&self, agent: &str) -> anyhow::Result<Vec<IngressRow>> {
        match self {
            Self::Postgres(s) => s.processing(agent).await,
            Self::InMemory(s) => s.processing(agent).await,
            Self::Port(_) => Ok(Vec::new()),
        }
    }

    pub async fn requeue(&self, id: i64, max_attempts: i32) -> anyhow::Result<Option<String>> {
        match self {
            Self::Postgres(s) => s.requeue(id, max_attempts).await,
            Self::InMemory(s) => s.requeue(id, max_attempts).await,
            Self::Port(_) => Ok(None),
        }
    }

    pub async fn queued_sessions(&self, agent: &str) -> anyhow::Result<Vec<(String, String)>> {
        match self {
            Self::Postgres(s) => s.queued_sessions(agent).await,
            Self::InMemory(s) => s.queued_sessions(agent).await,
            Self::Port(_) => Ok(Vec::new()),
        }
    }

    pub async fn due_deliveries(
        &self,
        tenant_id: &str,
        agent: &str,
        channels: &[String],
        stale_s: f64,
        limit: i64,
    ) -> anyhow::Result<Vec<IngressRow>> {
        match self {
            Self::Postgres(s) => {
                s.due_deliveries(tenant_id, agent, channels, stale_s, limit)
                    .await
            }
            Self::InMemory(s) => {
                s.due_deliveries(tenant_id, agent, channels, stale_s, limit)
                    .await
            }
            Self::Port(p) => {
                let rows = p.pending_deliveries(tenant_id, agent).await?;
                Ok(rows
                    .into_iter()
                    .filter(|r| channels.iter().any(|c| c == &r.channel))
                    .take(limit.max(0) as usize)
                    .collect())
            }
        }
    }

    pub async fn claim_delivery(
        &self,
        tenant_id: &str,
        agent: &str,
        id: i64,
        stale_s: f64,
    ) -> anyhow::Result<Option<IngressRow>> {
        match self {
            Self::Postgres(s) => s.claim_delivery(tenant_id, agent, id, stale_s).await,
            Self::InMemory(s) => s.claim_delivery(tenant_id, agent, id, stale_s).await,
            Self::Port(p) => {
                let Some(mut row) = p.get(id).await? else {
                    return Ok(None);
                };
                if row.tenant_id != tenant_id || row.agent != agent || !is_finished(&row) {
                    return Ok(None);
                }
                let now = Utc::now();
                let is_due = match row.delivery.as_deref() {
                    Some(DELIVERY_PENDING) => row.delivery_after.is_none_or(|t| t <= now),
                    Some(DELIVERY_SENDING) => row.delivery_at.is_some_and(|t| {
                        (now - t).num_milliseconds() as f64 > stale_s * 1000.0
                    }),
                    _ => false,
                };
                if !is_due {
                    return Ok(None);
                }
                let attempts = row.delivery_attempts + 1;
                p.update_delivery(
                    row.id,
                    DELIVERY_SENDING,
                    attempts,
                    row.delivered_parts,
                    row.delivery_error.as_deref(),
                    row.delivery_after,
                )
                .await?;
                row.delivery = Some(DELIVERY_SENDING.to_string());
                row.delivery_attempts = attempts;
                row.delivery_at = Some(now);
                Ok(Some(row))
            }
        }
    }

    pub async fn delivery_progress(&self, id: i64, parts: i32) -> anyhow::Result<()> {
        match self {
            Self::Postgres(s) => s.delivery_progress(id, parts).await,
            Self::InMemory(s) => s.delivery_progress(id, parts).await,
            Self::Port(p) => {
                if let Some(row) = p.get(id).await? {
                    let status = row.delivery.as_deref().unwrap_or(DELIVERY_SENDING);
                    p.update_delivery(
                        id,
                        status,
                        row.delivery_attempts,
                        parts,
                        row.delivery_error.as_deref(),
                        row.delivery_after,
                    )
                    .await?;
                }
                Ok(())
            }
        }
    }

    pub async fn retry_delivery(&self, id: i64, error: &str, after_s: f64) -> anyhow::Result<()> {
        match self {
            Self::Postgres(s) => s.retry_delivery(id, error, after_s).await,
            Self::InMemory(s) => s.retry_delivery(id, error, after_s).await,
            Self::Port(p) => {
                if let Some(row) = p.get(id).await? {
                    let next_after =
                        Utc::now() + chrono::Duration::milliseconds((after_s.max(0.0) * 1000.0) as i64);
                    p.update_delivery(
                        id,
                        DELIVERY_PENDING,
                        row.delivery_attempts,
                        row.delivered_parts,
                        Some(&clip_error(error)),
                        Some(next_after),
                    )
                    .await?;
                }
                Ok(())
            }
        }
    }

    pub async fn finish_delivery(
        &self,
        id: i64,
        outcome: &str,
        error: Option<&str>,
    ) -> anyhow::Result<()> {
        match self {
            Self::Postgres(s) => s.finish_delivery(id, outcome, error).await,
            Self::InMemory(s) => s.finish_delivery(id, outcome, error).await,
            Self::Port(p) => {
                if let Some(row) = p.get(id).await? {
                    let clipped = error.map(clip_error);
                    p.update_delivery(
                        id,
                        outcome,
                        row.delivery_attempts,
                        row.delivered_parts,
                        clipped.as_deref(),
                        None,
                    )
                    .await?;
                }
                Ok(())
            }
        }
    }

    pub fn supports_granular_queue(&self) -> bool {
        matches!(self, Self::Postgres(_) | Self::InMemory(_))
    }
}

// ============================================================================
// InMemoryIngressStore (CLI / non-DB runtime implementation)
// ============================================================================

struct InMemoryState {
    next_id: i64,
    records: BTreeMap<i64, IngressRow>,
    by_external: HashMap<(String, String, String, String), i64>,
    epochs: HashMap<(String, String, String, String), i32>,
    delivery_at_mono: HashMap<i64, Instant>,
    delivery_after_mono: HashMap<i64, Instant>,
}

impl Default for InMemoryState {
    fn default() -> Self {
        Self {
            next_id: 1,
            records: BTreeMap::new(),
            by_external: HashMap::new(),
            epochs: HashMap::new(),
            delivery_at_mono: HashMap::new(),
            delivery_after_mono: HashMap::new(),
        }
    }
}

/// Process-local ingress and conversation store implementing `agent_proto::IngressStorePort`.
#[derive(Default, Clone)]
pub struct InMemoryIngressStore {
    state: Arc<Mutex<InMemoryState>>,
}

impl InMemoryIngressStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn accept(
        &self,
        tenant_id: &str,
        agent: &str,
        session_id: &str,
        msg: &InboundMessage,
        deliver: bool,
    ) -> anyhow::Result<(IngressRow, bool)> {
        let mut st = self.state.lock().await;
        let key = (
            tenant_id.to_string(),
            agent.to_string(),
            msg.channel.clone(),
            msg.message_id.clone(),
        );
        if let Some(&id) = st.by_external.get(&key) {
            if let Some(existing) = st.records.get(&id) {
                return Ok((existing.clone(), false));
            }
        }
        let id = st.next_id;
        st.next_id += 1;
        let row = IngressRow {
            id,
            tenant_id: tenant_id.to_string(),
            agent: agent.to_string(),
            channel: msg.channel.clone(),
            external_id: msg.message_id.clone(),
            conversation_id: msg.conversation_id.clone(),
            user_id: msg.user_id.clone(),
            session_id: session_id.to_string(),
            text: msg.text.clone(),
            metadata: serde_json::to_value(&msg.metadata)?,
            status: STATUS_QUEUED.to_string(),
            attempts: 0,
            error_kind: None,
            reply: None,
            received_at: Utc::now(),
            started_at: None,
            finished_at: None,
            delivery: if deliver {
                Some(DELIVERY_PENDING.to_string())
            } else {
                None
            },
            delivery_attempts: 0,
            delivered_parts: 0,
            delivery_error: None,
            delivery_at: None,
            delivery_after: None,
        };
        st.by_external.insert(key, id);
        st.records.insert(id, row.clone());
        Ok((row, true))
    }

    pub async fn next_queued(
        &self,
        tenant_id: &str,
        agent: &str,
        session_id: &str,
    ) -> anyhow::Result<Option<IngressRow>> {
        let st = self.state.lock().await;
        Ok(st
            .records
            .values()
            .find(|r| {
                r.tenant_id == tenant_id
                    && r.agent == agent
                    && r.session_id == session_id
                    && r.status == STATUS_QUEUED
            })
            .cloned())
    }

    pub async fn queued_in_session(
        &self,
        tenant_id: &str,
        agent: &str,
        session_id: &str,
        limit: i64,
    ) -> anyhow::Result<Vec<IngressRow>> {
        let st = self.state.lock().await;
        Ok(st
            .records
            .values()
            .filter(|r| {
                r.tenant_id == tenant_id
                    && r.agent == agent
                    && r.session_id == session_id
                    && r.status == STATUS_QUEUED
            })
            .take(limit.max(0) as usize)
            .cloned()
            .collect())
    }

    pub async fn claim(&self, id: i64) -> anyhow::Result<Option<IngressRow>> {
        let mut st = self.state.lock().await;
        let Some(row) = st.records.get_mut(&id) else {
            return Ok(None);
        };
        if row.status != STATUS_QUEUED {
            return Ok(None);
        }
        row.status = STATUS_PROCESSING.to_string();
        row.attempts += 1;
        row.started_at = Some(Utc::now());
        Ok(Some(row.clone()))
    }

    pub async fn processing(&self, agent: &str) -> anyhow::Result<Vec<IngressRow>> {
        let st = self.state.lock().await;
        Ok(st
            .records
            .values()
            .filter(|r| r.agent == agent && r.status == STATUS_PROCESSING)
            .cloned()
            .collect())
    }

    pub async fn requeue(&self, id: i64, max_attempts: i32) -> anyhow::Result<Option<String>> {
        let mut st = self.state.lock().await;
        let Some(row) = st.records.get_mut(&id) else {
            return Ok(None);
        };
        if row.status != STATUS_PROCESSING {
            return Ok(None);
        }
        if row.attempts >= max_attempts {
            row.status = STATUS_DEAD.to_string();
            row.error_kind = Some("interrupted".to_string());
            row.finished_at = Some(Utc::now());
        } else {
            row.status = STATUS_QUEUED.to_string();
            row.error_kind = None;
            row.finished_at = None;
        }
        Ok(Some(row.status.clone()))
    }

    pub async fn queued_sessions(&self, agent: &str) -> anyhow::Result<Vec<(String, String)>> {
        let st = self.state.lock().await;
        let mut pairs: Vec<(String, String)> = st
            .records
            .values()
            .filter(|r| r.agent == agent && r.status == STATUS_QUEUED)
            .map(|r| (r.tenant_id.clone(), r.session_id.clone()))
            .collect();
        pairs.sort();
        pairs.dedup();
        Ok(pairs)
    }

    pub async fn due_deliveries(
        &self,
        tenant_id: &str,
        agent: &str,
        channels: &[String],
        stale_s: f64,
        limit: i64,
    ) -> anyhow::Result<Vec<IngressRow>> {
        let st = self.state.lock().await;
        let now = Instant::now();
        let out = st
            .records
            .values()
            .filter(|r| {
                r.tenant_id == tenant_id
                    && r.agent == agent
                    && channels.iter().any(|c| c == &r.channel)
                    && Self::is_due(&st, r, stale_s, now)
                    && !Self::is_held(&st, r)
            })
            .take(limit.max(0) as usize)
            .cloned()
            .collect();
        Ok(out)
    }

    pub async fn claim_delivery(
        &self,
        tenant_id: &str,
        agent: &str,
        id: i64,
        stale_s: f64,
    ) -> anyhow::Result<Option<IngressRow>> {
        let mut st = self.state.lock().await;
        let now = Instant::now();
        let eligible = st.records.get(&id).is_some_and(|r| {
            r.tenant_id == tenant_id
                && r.agent == agent
                && Self::is_due(&st, r, stale_s, now)
                && !Self::is_held(&st, r)
        });
        if !eligible {
            return Ok(None);
        }
        st.delivery_at_mono.insert(id, now);
        let row = st.records.get_mut(&id).expect("checked above");
        row.delivery = Some(DELIVERY_SENDING.to_string());
        row.delivery_attempts += 1;
        row.delivery_at = Some(Utc::now());
        Ok(Some(row.clone()))
    }

    pub async fn delivery_progress(&self, id: i64, parts: i32) -> anyhow::Result<()> {
        let mut st = self.state.lock().await;
        st.delivery_at_mono.insert(id, Instant::now());
        if let Some(row) = st.records.get_mut(&id) {
            row.delivered_parts = parts;
            row.delivery_at = Some(Utc::now());
        }
        Ok(())
    }

    pub async fn retry_delivery(&self, id: i64, error: &str, after_s: f64) -> anyhow::Result<()> {
        let mut st = self.state.lock().await;
        let delay = Duration::from_secs_f64(after_s.max(0.0));
        st.delivery_after_mono.insert(id, Instant::now() + delay);
        if let Some(row) = st.records.get_mut(&id) {
            row.delivery = Some(DELIVERY_PENDING.to_string());
            row.delivery_error = Some(clip_error(error));
            row.delivery_after = Some(
                Utc::now() + chrono::Duration::milliseconds((after_s.max(0.0) * 1000.0) as i64),
            );
        }
        Ok(())
    }

    pub async fn finish_delivery(
        &self,
        id: i64,
        outcome: &str,
        error: Option<&str>,
    ) -> anyhow::Result<()> {
        let mut st = self.state.lock().await;
        st.delivery_after_mono.remove(&id);
        if let Some(row) = st.records.get_mut(&id) {
            row.delivery = Some(outcome.to_string());
            row.delivery_error = error.map(clip_error);
            row.delivery_after = None;
            row.delivery_at = Some(Utc::now());
        }
        Ok(())
    }

    fn is_held(st: &InMemoryState, record: &IngressRow) -> bool {
        st.records.values().any(|r| {
            r.id < record.id
                && r.tenant_id == record.tenant_id
                && r.agent == record.agent
                && r.session_id == record.session_id
                && is_open_delivery(r.delivery.as_deref())
        })
    }

    fn is_due(st: &InMemoryState, record: &IngressRow, stale_s: f64, now: Instant) -> bool {
        if !is_finished(record) {
            return false;
        }
        match record.delivery.as_deref() {
            Some(DELIVERY_PENDING) => st
                .delivery_after_mono
                .get(&record.id)
                .is_none_or(|&after| after <= now),
            Some(DELIVERY_SENDING) => st
                .delivery_at_mono
                .get(&record.id)
                .is_some_and(|&at| now.saturating_duration_since(at).as_secs_f64() > stale_s),
            _ => false,
        }
    }
}

#[async_trait]
impl IngressStorePort for InMemoryIngressStore {
    async fn current_epoch(
        &self,
        tenant_id: &str,
        agent: &str,
        channel: &str,
        conversation_id: &str,
    ) -> anyhow::Result<i32> {
        let st = self.state.lock().await;
        let key = (
            tenant_id.to_string(),
            agent.to_string(),
            channel.to_string(),
            conversation_id.to_string(),
        );
        Ok(st.epochs.get(&key).copied().unwrap_or(0))
    }

    async fn reset_conversation(
        &self,
        tenant_id: &str,
        agent: &str,
        channel: &str,
        conversation_id: &str,
    ) -> anyhow::Result<i32> {
        let mut st = self.state.lock().await;
        let key = (
            tenant_id.to_string(),
            agent.to_string(),
            channel.to_string(),
            conversation_id.to_string(),
        );
        let entry = st.epochs.entry(key).or_insert(0);
        *entry += 1;
        Ok(*entry)
    }

    async fn enqueue(
        &self,
        tenant_id: &str,
        agent: &str,
        session_id: &str,
        msg: &InboundMessage,
    ) -> anyhow::Result<Option<IngressRow>> {
        let (row, created) = self
            .accept(tenant_id, agent, session_id, msg, false)
            .await?;
        Ok(if created { Some(row) } else { None })
    }

    async fn claim_pending(
        &self,
        tenant_id: &str,
        agent: &str,
        session_id: &str,
    ) -> anyhow::Result<Vec<IngressRow>> {
        let mut st = self.state.lock().await;
        let now = Utc::now();
        let mut out = Vec::new();
        for row in st.records.values_mut() {
            if row.tenant_id == tenant_id
                && row.agent == agent
                && row.session_id == session_id
                && row.status == STATUS_QUEUED
            {
                row.status = STATUS_PROCESSING.to_string();
                row.attempts += 1;
                row.started_at = Some(now);
                out.push(row.clone());
            }
        }
        Ok(out)
    }

    async fn mark_done(
        &self,
        ids: &[i64],
        reply: Option<&Value>,
        delivery: Option<&str>,
    ) -> anyhow::Result<()> {
        let mut st = self.state.lock().await;
        let now = Utc::now();
        let reply_val = reply.cloned().unwrap_or_else(|| json!({}));
        for id in ids {
            if let Some(row) = st.records.get_mut(id) {
                row.status = STATUS_DONE.to_string();
                row.reply = Some(reply_val.clone());
                row.error_kind = None;
                row.finished_at = Some(now);
                if let Some(d) = delivery {
                    row.delivery = Some(d.to_string());
                }
            }
        }
        Ok(())
    }

    async fn mark_failed(&self, ids: &[i64], error_kind: &str) -> anyhow::Result<()> {
        let mut st = self.state.lock().await;
        let now = Utc::now();
        for id in ids {
            if let Some(row) = st.records.get_mut(id) {
                row.status = STATUS_FAILED.to_string();
                row.error_kind = Some(error_kind.to_string());
                row.finished_at = Some(now);
            }
        }
        Ok(())
    }

    async fn pending_deliveries(
        &self,
        tenant_id: &str,
        agent: &str,
    ) -> anyhow::Result<Vec<IngressRow>> {
        let st = self.state.lock().await;
        let now = Instant::now();
        let out = st
            .records
            .values()
            .filter(|r| {
                r.tenant_id == tenant_id
                    && r.agent == agent
                    && Self::is_due(&st, r, 120.0, now)
                    && !Self::is_held(&st, r)
            })
            .cloned()
            .collect();
        Ok(out)
    }

    async fn update_delivery(
        &self,
        id: i64,
        delivery: &str,
        attempts: i32,
        parts: i32,
        error: Option<&str>,
        next_after: Option<DateTime<Utc>>,
    ) -> anyhow::Result<()> {
        let mut st = self.state.lock().await;
        let now_mono = Instant::now();
        st.delivery_at_mono.insert(id, now_mono);
        if let Some(after) = next_after {
            let delta = (after - Utc::now()).to_std().unwrap_or(Duration::ZERO);
            st.delivery_after_mono.insert(id, now_mono + delta);
        } else {
            st.delivery_after_mono.remove(&id);
        }
        if let Some(row) = st.records.get_mut(&id) {
            row.delivery = Some(delivery.to_string());
            row.delivery_attempts = attempts;
            row.delivered_parts = parts;
            row.delivery_error = error.map(clip_error);
            row.delivery_after = next_after;
            row.delivery_at = Some(Utc::now());
        }
        Ok(())
    }

    async fn get(&self, id: i64) -> anyhow::Result<Option<IngressRow>> {
        let st = self.state.lock().await;
        Ok(st.records.get(&id).cloned())
    }
}
