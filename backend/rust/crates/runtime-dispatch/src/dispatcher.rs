//! Session-serialized message dispatcher.
//!
//! Stores every inbound message before running it, enforces one active turn per session
//! via `SessionLockProvider` (in-memory or PostgreSQL advisory lock), supports
//! `QueueMode::{Followup, Collect, Steer}` with per-prefix debounce + typing hold,
//! isolates proactive turns (H8), enforces daily `TokenBudget` via `TokenUsagePort` (H6),
//! invokes `TurnRunnerPort::run_turn` (or `core_loop::TurnRunner::run_turn_with_options`
//! for mid-turn steering), persists replies to `IngressStorePort`, and sweeps orphaned
//! processing records on a background loop.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use agent_proto::{
    in_group, session_id_for, ChatHistoryReader, InboundMessage, IngressRow, IngressStorePort,
    Message, ModelError, RunTurnInput, SessionStore, TokenUsagePort, TurnObserver, TurnRunnerPort,
    DEFAULT_TENANT,
};
use async_trait::async_trait;
use chrono::{DateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use core_loop::{SteerSource, TurnRunner};
use runtime_store::{
    PostgresIngressStore, PostgresSessionLocks, PostgresSessionStore, Profile, QueueMode,
    SessionBusyError, TokenBudget,
};
use thiserror::Error;
use tokio::sync::{watch, Mutex, Notify, Semaphore};
use tokio::task::JoinHandle;
use tracing::warn;

use crate::ingress::{
    extract_metadata_map, is_finished, is_proactive, strip_nul, InMemoryIngressStore,
    InMemorySessionLocks, IngressBackend, PostgresSessionLockAdapter, SessionLockProvider,
    TurnReply, DELIVERY_SKIPPED, STATUS_QUEUED,
};
use crate::live::{
    ActiveTurnInfo, LiveAgent, LiveTurnTracker, StreamObserver, StreamWatcher,
};

pub const CLOSE_GRACE_S: f64 = 10.0;
pub const TYPING_KEEP: usize = 512;
const EXTERNAL_CACHE_KEEP: usize = 4096;

pub type BeforeTurnHook =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>> + Send + Sync>;
pub type OverBudgetHook = Arc<
    dyn Fn(String, String) -> Pin<Box<dyn Future<Output = anyhow::Result<Option<String>>> + Send>>
        + Send
        + Sync,
>;
pub type FinishedListener = Arc<dyn Fn(&IngressRow) + Send + Sync>;

#[derive(Debug, Error)]
#[error("{0}")]
pub struct BudgetSpentError(pub String);

/// Checks daily token limits (H6) before a turn begins.
pub fn check_token_budget(budget: TokenBudget, session_used: i64, total_used: i64) -> Option<String> {
    if session_used >= budget.per_session_per_day {
        return Some("this conversation's daily token budget is spent".to_string());
    }
    if total_used >= budget.per_day {
        return Some("the agent's daily token budget is spent".to_string());
    }
    None
}

/// Computes midnight (00:00:00) of the current local day in `timezone`, converted to UTC.
pub fn local_day_start(timezone: &str, now: DateTime<Utc>) -> DateTime<Utc> {
    if let Ok(tz) = Tz::from_str(timezone) {
        let local = now.with_timezone(&tz);
        let midnight = local.date_naive().and_time(NaiveTime::MIN);
        if let Some(dt) = tz.from_local_datetime(&midnight).earliest() {
            return dt.with_timezone(&Utc);
        }
    }
    let midnight = now.date_naive().and_time(NaiveTime::MIN);
    Utc.from_utc_datetime(&midnight)
}

#[derive(Debug, Clone)]
pub struct DispatchSettings {
    pub tenant_id: String,
    pub max_concurrent_turns: usize,
    pub max_attempts: i32,
    pub sweep_interval_s: f64,
    pub poll_s: f64,
    pub queue_mode: QueueMode,
    pub queue_by_channel: BTreeMap<String, QueueMode>,
    pub debounce_s: f64,
    pub max_wait_s: f64,
    pub max_batch: usize,
    /// Channel name prefix -> `(debounce_s, max_wait_s)`; longest matching prefix wins.
    pub wait_by_prefix: BTreeMap<String, (f64, f64)>,
    pub typing_hold_s: f64,
    pub typing_max_wait_s: f64,
}

impl Default for DispatchSettings {
    fn default() -> Self {
        Self {
            tenant_id: DEFAULT_TENANT.to_string(),
            max_concurrent_turns: 4,
            max_attempts: 3,
            sweep_interval_s: 30.0,
            poll_s: 1.0,
            queue_mode: QueueMode::Followup,
            queue_by_channel: BTreeMap::new(),
            debounce_s: 0.8,
            max_wait_s: 3.0,
            max_batch: 20,
            wait_by_prefix: BTreeMap::new(),
            typing_hold_s: 5.0,
            typing_max_wait_s: 30.0,
        }
    }
}

impl DispatchSettings {
    /// Builds `DispatchSettings` from a `runtime_store::Profile`'s `[loop]` section.
    pub fn from_profile(profile: &Profile, tenant_id: impl Into<String>) -> Self {
        let loop_sec = &profile.loop_section;
        let wait_by_prefix = loop_sec
            .queue_wait_by_prefix
            .iter()
            .map(|(prefix, cw)| (prefix.clone(), (cw.debounce_s, cw.max_wait_s)))
            .collect();
        Self {
            tenant_id: tenant_id.into(),
            queue_mode: loop_sec.queue_mode,
            queue_by_channel: loop_sec.queue_by_channel.clone(),
            debounce_s: loop_sec.queue_debounce_s,
            max_wait_s: loop_sec.queue_max_wait_s,
            max_batch: loop_sec.queue_max_batch,
            wait_by_prefix,
            typing_hold_s: loop_sec.queue_typing_hold_s,
            typing_max_wait_s: loop_sec.queue_typing_max_wait_s,
            ..Self::default()
        }
    }

    pub fn mode_for(&self, channel: &str) -> QueueMode {
        self.queue_by_channel
            .get(channel)
            .copied()
            .unwrap_or(self.queue_mode)
    }

    /// Returns `(debounce_s, max_wait_s)` for `channel`; longest matching prefix in
    /// `wait_by_prefix` wins.
    pub fn wait_for(&self, channel: &str) -> (f64, f64) {
        let best = self
            .wait_by_prefix
            .iter()
            .filter(|(prefix, _)| channel.starts_with(prefix.as_str()))
            .max_by_key(|(prefix, _)| prefix.len());
        match best {
            Some((_, &(debounce, max_wait))) => (debounce, max_wait),
            None => (self.debounce_s, self.max_wait_s),
        }
    }
}

struct DispatcherState {
    draining: HashSet<String>,
    wanted: HashSet<String>,
    finished: HashMap<i64, Arc<Notify>>,
    observers: HashMap<i64, Arc<StreamObserver>>,
    listeners: Vec<FinishedListener>,
    typing_until: HashMap<(String, String), Instant>,
    arrival_seq: HashMap<String, u64>,
    external_ids: HashMap<(String, String), i64>,
    tasks: HashMap<u64, JoinHandle<()>>,
}

impl Default for DispatcherState {
    fn default() -> Self {
        Self {
            draining: HashSet::new(),
            wanted: HashSet::new(),
            finished: HashMap::new(),
            observers: HashMap::new(),
            listeners: Vec::new(),
            typing_until: HashMap::new(),
            arrival_seq: HashMap::new(),
            external_ids: HashMap::new(),
            tasks: HashMap::new(),
        }
    }
}

struct DispatcherInner {
    live: LiveAgent,
    runner: Arc<dyn TurnRunnerPort>,
    steer_runner: Option<Arc<TurnRunner>>,
    store: Arc<dyn SessionStore>,
    ingress: IngressBackend,
    locks: Arc<dyn SessionLockProvider>,
    sessions: Option<Arc<PostgresSessionStore>>,
    token_usage: Option<Arc<dyn TokenUsagePort>>,
    before_turn: Option<BeforeTurnHook>,
    over_budget: Option<OverBudgetHook>,
    tracker: LiveTurnTracker,
    settings: DispatchSettings,
    slots: Arc<Semaphore>,
    next_task_id: AtomicU64,
    state: StdMutex<DispatcherState>,
}

/// Builder for configuring `Dispatcher` with optional Postgres stores, token usage port,
/// mid-turn steering runner, and hooks.
pub struct DispatcherBuilder {
    live: LiveAgent,
    runner: Arc<dyn TurnRunnerPort>,
    steer_runner: Option<Arc<TurnRunner>>,
    store: Arc<dyn SessionStore>,
    ingress: IngressBackend,
    locks: Arc<dyn SessionLockProvider>,
    sessions: Option<Arc<PostgresSessionStore>>,
    token_usage: Option<Arc<dyn TokenUsagePort>>,
    before_turn: Option<BeforeTurnHook>,
    over_budget: Option<OverBudgetHook>,
    tracker: LiveTurnTracker,
    settings: DispatchSettings,
}

impl DispatcherBuilder {
    pub fn new(
        live: LiveAgent,
        runner: Arc<dyn TurnRunnerPort>,
        store: Arc<dyn SessionStore>,
        ingress: Arc<dyn IngressStorePort>,
    ) -> Self {
        Self {
            live,
            runner,
            steer_runner: None,
            store,
            ingress: IngressBackend::from_port(ingress),
            locks: Arc::new(InMemorySessionLocks::new()),
            sessions: None,
            token_usage: None,
            before_turn: None,
            over_budget: None,
            tracker: LiveTurnTracker::new(),
            settings: DispatchSettings::default(),
        }
    }

    pub fn settings(mut self, settings: DispatchSettings) -> Self {
        self.settings = settings;
        self
    }

    pub fn postgres_ingress(mut self, store: Arc<PostgresIngressStore>) -> Self {
        self.ingress = IngressBackend::from_postgres(store);
        self
    }

    pub fn in_memory_ingress(mut self, store: Arc<InMemoryIngressStore>) -> Self {
        self.ingress = IngressBackend::from_in_memory(store);
        self
    }

    pub fn locks(mut self, locks: Arc<dyn SessionLockProvider>) -> Self {
        self.locks = locks;
        self
    }

    pub fn postgres_locks(mut self, locks: PostgresSessionLocks) -> Self {
        self.locks = Arc::new(PostgresSessionLockAdapter::new(locks));
        self
    }

    pub fn sessions(mut self, sessions: Arc<PostgresSessionStore>) -> Self {
        self.sessions = Some(sessions);
        self
    }

    pub fn token_usage(mut self, usage: Arc<dyn TokenUsagePort>) -> Self {
        self.token_usage = Some(usage);
        self
    }

    pub fn steer_runner(mut self, runner: Arc<TurnRunner>) -> Self {
        self.steer_runner = Some(runner);
        self
    }

    pub fn before_turn(mut self, hook: BeforeTurnHook) -> Self {
        self.before_turn = Some(hook);
        self
    }

    pub fn over_budget(mut self, hook: OverBudgetHook) -> Self {
        self.over_budget = Some(hook);
        self
    }

    pub fn tracker(mut self, tracker: LiveTurnTracker) -> Self {
        self.tracker = tracker;
        self
    }

    pub fn build(self) -> Dispatcher {
        let slots = Arc::new(Semaphore::new(self.settings.max_concurrent_turns.max(1)));
        Dispatcher {
            inner: Arc::new(DispatcherInner {
                live: self.live,
                runner: self.runner,
                steer_runner: self.steer_runner,
                store: self.store,
                ingress: self.ingress,
                locks: self.locks,
                sessions: self.sessions,
                token_usage: self.token_usage,
                before_turn: self.before_turn,
                over_budget: self.over_budget,
                tracker: self.tracker,
                settings: self.settings,
                slots,
                next_task_id: AtomicU64::new(1),
                state: StdMutex::new(DispatcherState::default()),
            }),
        }
    }
}

/// Runs inbound messages from any channel: stores first, serializes turns per session,
/// handles debounce/collect/steer/typing-hold, checks H6 token budget, isolates H8
/// proactive turns, and notifies listeners upon completion.
#[derive(Clone)]
pub struct Dispatcher {
    inner: Arc<DispatcherInner>,
}

impl Dispatcher {
    pub fn builder(
        live: LiveAgent,
        runner: Arc<dyn TurnRunnerPort>,
        store: Arc<dyn SessionStore>,
        ingress: Arc<dyn IngressStorePort>,
    ) -> DispatcherBuilder {
        DispatcherBuilder::new(live, runner, store, ingress)
    }

    pub fn new(
        live: LiveAgent,
        runner: Arc<dyn TurnRunnerPort>,
        store: Arc<dyn SessionStore>,
        ingress: Arc<dyn IngressStorePort>,
        settings: DispatchSettings,
    ) -> Self {
        DispatcherBuilder::new(live, runner, store, ingress)
            .settings(settings)
            .build()
    }

    pub fn tenant_id(&self) -> &str {
        &self.inner.settings.tenant_id
    }

    pub fn settings(&self) -> &DispatchSettings {
        &self.inner.settings
    }

    pub fn live(&self) -> &LiveAgent {
        &self.inner.live
    }

    pub fn agent_name(&self) -> String {
        self.inner.live.current().agent_name
    }

    pub fn store(&self) -> &Arc<dyn SessionStore> {
        &self.inner.store
    }

    pub fn ingress_backend(&self) -> &IngressBackend {
        &self.inner.ingress
    }

    pub fn ingress_port(&self) -> Arc<dyn IngressStorePort> {
        self.inner.ingress.as_port()
    }

    pub fn tracker(&self) -> &LiveTurnTracker {
        &self.inner.tracker
    }

    /// Notes that the user in `(channel, conversation_id)` is typing: extends any active
    /// collect/steer wait by `typing_hold_s` (bounded by `typing_max_wait_s`).
    pub fn note_typing(&self, channel: &str, conversation_id: &str) {
        let hold_s = self.inner.settings.typing_hold_s;
        if hold_s <= 0.0 {
            return;
        }
        let now = Instant::now();
        let until = now + Duration::from_secs_f64(hold_s);
        let mut st = self.inner.state.lock().expect("dispatcher state poisoned");
        if st.typing_until.len() > TYPING_KEEP {
            st.typing_until.retain(|_, &mut exp| exp > now);
        }
        st.typing_until
            .insert((channel.to_string(), conversation_id.to_string()), until);
    }

    pub async fn session_for(&self, channel: &str, conversation_id: &str) -> anyhow::Result<String> {
        let agent = self.agent_name();
        let epoch = self
            .inner
            .ingress
            .current_epoch(self.tenant_id(), &agent, channel, conversation_id)
            .await?;
        session_id_for(&agent, channel, conversation_id, epoch)
    }

    /// Starts the conversation over at the next epoch; old sessions remain readable.
    pub async fn reset(&self, channel: &str, conversation_id: &str) -> anyhow::Result<String> {
        let agent = self.agent_name();
        let epoch = self
            .inner
            .ingress
            .reset_conversation(self.tenant_id(), &agent, channel, conversation_id)
            .await?;
        session_id_for(&agent, channel, conversation_id, epoch)
    }

    /// Newest `limit` messages of the conversation's current session, oldest first.
    pub async fn history(
        &self,
        channel: &str,
        conversation_id: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<Message>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let session_id = self.session_for(channel, conversation_id).await?;
        let mut messages = self
            .inner
            .store
            .load(self.tenant_id(), &session_id)
            .await?;
        if messages.len() > limit {
            let split = messages.len() - limit;
            messages.drain(0..split);
        }
        Ok(messages)
    }

    /// Stores the message (deduplicated by channel + external message id) and schedules
    /// its session drain. Returns `(record, created)`.
    pub async fn accept(
        &self,
        inbound: InboundMessage,
        observer: Option<Arc<StreamObserver>>,
        deliver: bool,
    ) -> anyhow::Result<(IngressRow, bool)> {
        let clean = strip_nul(&inbound);
        let agent = self.agent_name();
        let session_id = self
            .session_for(&clean.channel, &clean.conversation_id)
            .await?;

        {
            let mut st = self.inner.state.lock().expect("dispatcher state poisoned");
            st.typing_until
                .remove(&(clean.channel.clone(), clean.conversation_id.clone()));
        }

        let (record, created) = match self
            .inner
            .ingress
            .accept(self.tenant_id(), &agent, &session_id, &clean, deliver)
            .await?
        {
            Some(pair) => pair,
            None => {
                // `IngressStorePort::enqueue` returned `None` (duplicate external_id).
                let existing_id = {
                    let st = self.inner.state.lock().expect("dispatcher state poisoned");
                    st.external_ids
                        .get(&(clean.channel.clone(), clean.message_id.clone()))
                        .copied()
                };
                if let Some(id) = existing_id {
                    if let Some(row) = self.inner.ingress.get(id).await? {
                        (row, false)
                    } else {
                        anyhow::bail!(
                            "duplicate inbound message {}:{} could not be loaded",
                            clean.channel,
                            clean.message_id
                        );
                    }
                } else {
                    anyhow::bail!(
                        "duplicate inbound message {}:{} already exists in ingress store",
                        clean.channel,
                        clean.message_id
                    );
                }
            }
        };

        {
            let mut st = self.inner.state.lock().expect("dispatcher state poisoned");
            if st.external_ids.len() > EXTERNAL_CACHE_KEEP {
                st.external_ids.clear();
            }
            st.external_ids
                .insert((record.channel.clone(), record.external_id.clone()), record.id);
            *st.arrival_seq.entry(record.session_id.clone()).or_insert(0) += 1;
            if let Some(obs) = observer {
                if !is_finished(&record) {
                    st.observers.insert(record.id, obs);
                }
            }
        }

        if record.status == STATUS_QUEUED {
            self.schedule(&record.session_id);
        }
        Ok((record, created))
    }

    pub fn unwatch(&self, ingress_id: i64) {
        let mut st = self.inner.state.lock().expect("dispatcher state poisoned");
        st.observers.remove(&ingress_id);
    }

    pub async fn get_record(&self, ingress_id: i64) -> anyhow::Result<Option<IngressRow>> {
        let row = self.inner.ingress.get(ingress_id).await?;
        Ok(row.filter(|r| r.tenant_id == self.tenant_id()))
    }

    pub async fn finish_delivery(
        &self,
        ingress_id: i64,
        outcome: &str,
        error: Option<&str>,
    ) -> anyhow::Result<()> {
        self.inner
            .ingress
            .finish_delivery(ingress_id, outcome, error)
            .await
    }

    /// Waits until `ingress_id` reaches a finished status or `timeout` elapses.
    pub async fn wait(&self, ingress_id: i64, timeout: Duration) -> anyhow::Result<IngressRow> {
        let deadline = Instant::now() + timeout;
        let poll = Duration::from_secs_f64(self.inner.settings.poll_s.max(0.05));
        loop {
            let record = self
                .get_record(ingress_id)
                .await?
                .ok_or_else(|| anyhow::anyhow!("ingress record {ingress_id} not found"))?;
            let now = Instant::now();
            if is_finished(&record) || now >= deadline {
                return Ok(record);
            }
            let notify = {
                let mut st = self.inner.state.lock().expect("dispatcher state poisoned");
                st.finished
                    .entry(ingress_id)
                    .or_insert_with(|| Arc::new(Notify::new()))
                    .clone()
            };
            let remaining = deadline.saturating_duration_since(now);
            let wait_for = remaining.min(poll);
            let _ = tokio::time::timeout(wait_for, notify.notified()).await;
        }
    }

    /// Schedules a background drain for `session_id` (deduplicated while already draining).
    pub fn schedule(&self, session_id: &str) {
        let task_id;
        {
            let mut st = self.inner.state.lock().expect("dispatcher state poisoned");
            st.wanted.insert(session_id.to_string());
            if st.draining.contains(session_id) {
                return;
            }
            st.draining.insert(session_id.to_string());
            task_id = self.inner.next_task_id.fetch_add(1, Ordering::Relaxed);
        }

        let inner = Arc::clone(&self.inner);
        let sid = session_id.to_string();
        let handle = tokio::spawn(async move {
            drain_session(Arc::clone(&inner), sid).await;
            let mut st = inner.state.lock().expect("dispatcher state poisoned");
            st.tasks.remove(&task_id);
        });

        let mut st = self.inner.state.lock().expect("dispatcher state poisoned");
        if !handle.is_finished() {
            st.tasks.insert(task_id, handle);
        }
    }

    /// Registers a non-blocking callback invoked after each lead record ends (done or failed).
    pub fn on_finished(&self, listener: FinishedListener) {
        let mut st = self.inner.state.lock().expect("dispatcher state poisoned");
        st.listeners.push(listener);
    }

    /// Re-queues messages left `processing` by a crashed process (whose session lock is free)
    /// and schedules every session with queued messages.
    pub async fn sweep(&self) -> anyhow::Result<()> {
        let agent = self.agent_name();
        let processing = self.inner.ingress.processing(&agent).await?;
        for record in processing {
            let is_draining = {
                let st = self.inner.state.lock().expect("dispatcher state poisoned");
                st.draining.contains(&record.session_id)
            };
            if is_draining {
                continue;
            }
            let lock = match self
                .inner
                .locks
                .acquire(&record.tenant_id, &record.session_id, Some(Duration::ZERO))
                .await
            {
                Ok(guard) => guard,
                Err(err) => {
                    if err.downcast_ref::<SessionBusyError>().is_some() {
                        continue;
                    }
                    warn!(
                        session_id = %record.session_id,
                        error = %err,
                        "sweep failed to probe session lock"
                    );
                    continue;
                }
            };
            let requeue_res = self
                .inner
                .ingress
                .requeue(record.id, self.inner.settings.max_attempts)
                .await;
            if let Err(err) = lock.release().await {
                warn!(
                    session_id = %record.session_id,
                    error = %err,
                    "sweep failed to release session lock"
                );
            }
            if let Ok(Some(status)) = requeue_res {
                warn!(
                    ingress_id = record.id,
                    status = %status,
                    "message was left processing; requeued"
                );
            }
        }

        for (tenant_id, session_id) in self.inner.ingress.queued_sessions(&agent).await? {
            if tenant_id == self.tenant_id() {
                self.schedule(&session_id);
            }
        }
        Ok(())
    }

    /// Runs `sweep()` periodically until `shutdown` signals `true` or closes.
    pub async fn run_sweeper(&self, mut shutdown: watch::Receiver<bool>) {
        let interval = Duration::from_secs_f64(self.inner.settings.sweep_interval_s.max(0.5));
        loop {
            if *shutdown.borrow() {
                break;
            }
            if let Err(err) = self.sweep().await {
                warn!(error = %err, "ingress sweep failed");
            }
            tokio::select! {
                _ = tokio::time::sleep(interval) => {}
                res = shutdown.changed() => {
                    if res.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
            }
        }
    }

    /// Lets running turns finish for `grace`, then aborts remaining drain tasks.
    pub async fn close(&self, grace: Duration) {
        let handles: Vec<JoinHandle<()>> = {
            let mut st = self.inner.state.lock().expect("dispatcher state poisoned");
            st.tasks.drain().map(|(_, h)| h).collect()
        };
        if handles.is_empty() {
            return;
        }
        let mut abort_handles = Vec::with_capacity(handles.len());
        let mut join_futs = Vec::with_capacity(handles.len());
        for h in handles {
            abort_handles.push(h.abort_handle());
            join_futs.push(h);
        }
        let all = futures::future::join_all(join_futs);
        if tokio::time::timeout(grace, all).await.is_err() {
            for ah in abort_handles {
                ah.abort();
            }
        }
    }
}

#[async_trait]
impl ChatHistoryReader for Dispatcher {
    async fn read(
        &self,
        channel: &str,
        conversation_id: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<Message>> {
        self.history(channel, conversation_id, limit).await
    }
}

#[async_trait]
impl StreamWatcher for Dispatcher {
    async fn poll_record(&self, ingress_id: i64) -> Option<IngressRow> {
        self.get_record(ingress_id).await.ok().flatten()
    }

    fn unwatch(&self, ingress_id: i64) {
        Dispatcher::unwatch(self, ingress_id);
    }
}

// ============================================================================
// Internal session drain, debounce, batching, steering, and turn execution
// ============================================================================

struct DrainGuard {
    inner: Arc<DispatcherInner>,
    session_id: String,
}

impl Drop for DrainGuard {
    fn drop(&mut self) {
        let mut st = self.inner.state.lock().expect("dispatcher state poisoned");
        st.draining.remove(&self.session_id);
        st.wanted.remove(&self.session_id);
    }
}

async fn drain_session(inner: Arc<DispatcherInner>, session_id: String) {
    let _drain_guard = DrainGuard {
        inner: Arc::clone(&inner),
        session_id: session_id.clone(),
    };

    let Ok(_slot) = Arc::clone(&inner.slots).acquire_owned().await else {
        return;
    };

    let lock = match inner
        .locks
        .acquire(&inner.settings.tenant_id, &session_id, None)
        .await
    {
        Ok(guard) => guard,
        Err(err) => {
            warn!(session_id = %session_id, error = %err, "drain failed to acquire session lock");
            return;
        }
    };

    let res = drain_session_locked(&inner, &session_id).await;
    if let Err(err) = res {
        warn!(session_id = %session_id, error = %err, "drain of session stopped");
    }

    if let Err(err) = lock.release().await {
        warn!(session_id = %session_id, error = %err, "drain failed to release session lock");
    }
}

async fn drain_session_locked(
    inner: &Arc<DispatcherInner>,
    session_id: &str,
) -> anyhow::Result<()> {
    let tenant_id = inner.settings.tenant_id.clone();

    loop {
        let should_continue = {
            let mut st = inner.state.lock().expect("dispatcher state poisoned");
            st.wanted.remove(session_id)
        };
        if !should_continue {
            break;
        }

        let agent = inner.live.current().agent_name;

        if inner.ingress.supports_granular_queue() {
            while let Some(queued) = inner
                .ingress
                .next_queued(&tenant_id, &agent, session_id)
                .await?
            {
                let mode = inner.settings.mode_for(&queued.channel);
                if mode != QueueMode::Followup && !is_proactive(&queued) {
                    wait_quiet(inner, &queued, &agent).await?;
                }
                let Some(claimed) = inner.ingress.claim(queued.id).await? else {
                    continue;
                };
                let limit = inner.settings.max_batch.saturating_sub(1);
                let joined = if mode != QueueMode::Followup {
                    gather_same_user(inner, &claimed, &agent, limit).await?
                } else {
                    Vec::new()
                };
                process_turn(inner, claimed, joined, mode == QueueMode::Steer).await;
            }
        } else {
            // Generic `IngressStorePort` path: debounce via arrival sequence, then claim_pending
            // and partition into ordered batches honoring H8 and user boundaries.
            let mut claimed_rows = inner
                .ingress
                .claim_pending(&tenant_id, &agent, session_id)
                .await?;
            if claimed_rows.is_empty() {
                continue;
            }
            if let Some(first) = claimed_rows.first() {
                let mode = inner.settings.mode_for(&first.channel);
                if mode != QueueMode::Followup && !is_proactive(first) {
                    wait_quiet_by_seq(inner, first).await;
                    let more = inner
                        .ingress
                        .claim_pending(&tenant_id, &agent, session_id)
                        .await?;
                    claimed_rows.extend(more);
                }
            }
            let batches = partition_claimed_rows(claimed_rows, &inner.settings);
            for (lead, joined, steer) in batches {
                process_turn(inner, lead, joined, steer).await;
            }
        }
    }

    Ok(())
}

/// Partitions a sorted slice of claimed rows into ordered `(lead, joined, steer)` batches,
/// respecting `QueueMode`, `max_batch`, per-user boundaries, and H8 proactive isolation.
fn partition_claimed_rows(
    rows: Vec<IngressRow>,
    settings: &DispatchSettings,
) -> Vec<(IngressRow, Vec<IngressRow>, bool)> {
    let mut out = Vec::new();
    let mut iter = rows.into_iter().peekable();
    while let Some(lead) = iter.next() {
        let mode = settings.mode_for(&lead.channel);
        let proactive = is_proactive(&lead);
        let mut joined = Vec::new();
        if mode != QueueMode::Followup && !proactive {
            let max_extra = settings.max_batch.saturating_sub(1);
            while joined.len() < max_extra {
                let can_join = iter.peek().is_some_and(|next| {
                    next.user_id == lead.user_id
                        && next.channel == lead.channel
                        && !is_proactive(next)
                });
                if !can_join {
                    break;
                }
                if let Some(next) = iter.next() {
                    joined.push(next);
                }
            }
        }
        let steer = mode == QueueMode::Steer && !proactive;
        out.push((lead, joined, steer));
    }
    out
}

/// Waits until no new message arrives for `debounce_s` (bounded by `max_wait_s`, extended to
/// `max(max_wait_s, typing_max_wait_s)` while typing signals arrive).
async fn wait_quiet(
    inner: &Arc<DispatcherInner>,
    lead: &IngressRow,
    agent: &str,
) -> anyhow::Result<()> {
    let settings = &inner.settings;
    let (debounce_s, max_wait_s) = settings.wait_for(&lead.channel);
    let key = (lead.channel.clone(), lead.conversation_id.clone());
    let started = Instant::now();
    let probe_limit = (settings.max_batch + 1) as i64;
    let mut count = inner
        .ingress
        .queued_in_session(&settings.tenant_id, agent, &lead.session_id, probe_limit)
        .await?
        .len();

    loop {
        let typing_until = {
            let st = inner.state.lock().expect("dispatcher state poisoned");
            st.typing_until.get(&key).copied()
        };
        let typed = typing_until.is_some_and(|until| until > started);
        let cap_s = if typed {
            max_wait_s.max(settings.typing_max_wait_s)
        } else {
            max_wait_s
        };
        let cap = started + Duration::from_secs_f64(cap_s.max(0.0));
        let now = Instant::now();
        if now >= cap {
            return Ok(());
        }
        let remaining = cap.saturating_duration_since(now);
        let pause = Duration::from_secs_f64(debounce_s.max(0.0)).min(remaining);
        if pause.is_zero() {
            return Ok(());
        }
        tokio::time::sleep(pause).await;

        let new_count = inner
            .ingress
            .queued_in_session(&settings.tenant_id, agent, &lead.session_id, probe_limit)
            .await?
            .len();
        let typing_active = {
            let st = inner.state.lock().expect("dispatcher state poisoned");
            st.typing_until
                .get(&key)
                .is_some_and(|&until| Instant::now() < until)
        };
        if new_count == count && !typing_active {
            return Ok(());
        }
        count = new_count;
    }
}

async fn wait_quiet_by_seq(inner: &Arc<DispatcherInner>, lead: &IngressRow) {
    let settings = &inner.settings;
    let (debounce_s, max_wait_s) = settings.wait_for(&lead.channel);
    let key = (lead.channel.clone(), lead.conversation_id.clone());
    let started = Instant::now();
    let mut seq = {
        let st = inner.state.lock().expect("dispatcher state poisoned");
        st.arrival_seq.get(&lead.session_id).copied().unwrap_or(0)
    };

    loop {
        let typing_until = {
            let st = inner.state.lock().expect("dispatcher state poisoned");
            st.typing_until.get(&key).copied()
        };
        let typed = typing_until.is_some_and(|until| until > started);
        let cap_s = if typed {
            max_wait_s.max(settings.typing_max_wait_s)
        } else {
            max_wait_s
        };
        let cap = started + Duration::from_secs_f64(cap_s.max(0.0));
        let now = Instant::now();
        if now >= cap {
            return;
        }
        let remaining = cap.saturating_duration_since(now);
        let pause = Duration::from_secs_f64(debounce_s.max(0.0)).min(remaining);
        if pause.is_zero() {
            return;
        }
        tokio::time::sleep(pause).await;

        let (new_seq, typing_active) = {
            let st = inner.state.lock().expect("dispatcher state poisoned");
            let s = st.arrival_seq.get(&lead.session_id).copied().unwrap_or(0);
            let typing = st
                .typing_until
                .get(&key)
                .is_some_and(|&until| Instant::now() < until);
            (s, typing)
        };
        if new_seq == seq && !typing_active {
            return;
        }
        seq = new_seq;
    }
}

/// Claims up to `limit` queued messages from the same non-proactive user in order.
/// Proactive messages (H8) never join a customer turn and never pull other messages in.
async fn gather_same_user(
    inner: &Arc<DispatcherInner>,
    lead: &IngressRow,
    agent: &str,
    limit: usize,
) -> anyhow::Result<Vec<IngressRow>> {
    if limit == 0 || is_proactive(lead) {
        return Ok(Vec::new());
    }
    let candidates = inner
        .ingress
        .queued_in_session(
            &inner.settings.tenant_id,
            agent,
            &lead.session_id,
            limit as i64,
        )
        .await?;
    let mut joined = Vec::new();
    for record in candidates {
        if record.user_id != lead.user_id || is_proactive(&record) {
            break;
        }
        match inner.ingress.claim(record.id).await? {
            Some(claimed) => joined.push(claimed),
            None => break,
        }
    }
    Ok(joined)
}

/// Live mid-turn `SteerSource` used in `QueueMode::Steer` when backed by `core_loop::TurnRunner`.
struct DispatcherSteerSource {
    inner: Arc<DispatcherInner>,
    lead: IngressRow,
    agent: String,
    joined: Arc<Mutex<Vec<IngressRow>>>,
    max_batch: usize,
}

#[async_trait]
impl SteerSource for DispatcherSteerSource {
    async fn take_pending(&self) -> anyhow::Result<Vec<String>> {
        if !self.inner.ingress.supports_granular_queue() || is_proactive(&self.lead) {
            return Ok(Vec::new());
        }
        let current_len = self.joined.lock().await.len();
        let remaining = self.max_batch.saturating_sub(1 + current_len);
        if remaining == 0 {
            return Ok(Vec::new());
        }
        let more = gather_same_user(&self.inner, &self.lead, &self.agent, remaining).await?;
        if more.is_empty() {
            return Ok(Vec::new());
        }
        let texts: Vec<String> = more.iter().map(|r| r.text.clone()).collect();
        self.joined.lock().await.extend(more);
        Ok(texts)
    }
}

async fn process_turn(
    inner: &Arc<DispatcherInner>,
    lead: IngressRow,
    initial_joined: Vec<IngressRow>,
    steer: bool,
) {
    let observer = {
        let mut st = inner.state.lock().expect("dispatcher state poisoned");
        st.observers.remove(&lead.id)
    };

    if let Some(ref before) = inner.before_turn {
        if let Err(err) = before().await {
            warn!(error = %err, "before_turn refresh hook failed");
        }
    }

    let snapshot = inner.live.current();
    let proactive = is_proactive(&lead);
    let setup = snapshot.for_turn(&lead.channel, proactive);
    tracing::info!(role = ?setup.role, channel = %lead.channel, proactive, "turn role");

    inner.tracker.begin(ActiveTurnInfo {
        ingress_id: lead.id,
        session_id: lead.session_id.clone(),
        channel: lead.channel.clone(),
        conversation_id: lead.conversation_id.clone(),
        user_id: lead.user_id.clone(),
        proactive,
        started_at: Utc::now(),
        stage: "running".to_string(),
    });

    let mut texts = Vec::with_capacity(1 + initial_joined.len());
    texts.push(lead.text.clone());
    for rec in &initial_joined {
        texts.push(rec.text.clone());
    }
    let collected = texts.len();

    let metadata_map = extract_metadata_map(&lead.metadata);
    let (sender_name, account_owner_name) = {
        let pick_meta = |key: &str| -> Option<String> {
            let accept = |raw: &str| -> Option<String> {
                let trimmed = raw.trim();
                if trimmed.is_empty() || (key == "sender_name" && trimmed == "Người dùng") {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            };
            if let Some(found) = metadata_map.get(key).and_then(|v| accept(v.as_str())) {
                return Some(found);
            }
            for rec in &initial_joined {
                let map = extract_metadata_map(&rec.metadata);
                if let Some(found) = map.get(key).and_then(|v| accept(v.as_str())) {
                    return Some(found);
                }
            }
            None
        };
        let sender_name = pick_meta("sender_name").filter(|s| s != "Người dùng");
        let account_owner_name = pick_meta("account_owner_name");
        (sender_name, account_owner_name)
    };
    let joined_shared = Arc::new(Mutex::new(initial_joined));
    let mut reply: Option<TurnReply> = None;
    let mut error_kind = "unknown".to_string();

    let run_outcome: anyhow::Result<TurnReply> = async {
        // H6: enforce daily token budget before running the turn.
        if let Some(ref check) = inner.over_budget {
            if let Some(spent) =
                check(inner.settings.tenant_id.clone(), lead.session_id.clone()).await?
            {
                return Err(BudgetSpentError(spent).into());
            }
        } else if let Some(ref usage_port) = inner.token_usage {
            let since = local_day_start(&snapshot.timezone, Utc::now());
            let (in_session, total) = usage_port
                .used_since(&inner.settings.tenant_id, &lead.session_id, since)
                .await?;
            if let Some(spent) = check_token_budget(snapshot.budget, in_session, total) {
                return Err(BudgetSpentError(spent).into());
            }
        }

        if let Some(ref sessions) = inner.sessions {
            sessions
                .open_session(
                    &inner.settings.tenant_id,
                    &lead.session_id,
                    Some(&lead.channel),
                    Some(&lead.user_id),
                )
                .await?;
        }

        let input = RunTurnInput {
            tenant_id: inner.settings.tenant_id.clone(),
            agent: snapshot.agent_name.clone(),
            session_id: lead.session_id.clone(),
            user_id: Some(lead.user_id.clone()),
            channel: Some(lead.channel.clone()),
            conversation_id: Some(lead.conversation_id.clone()),
            is_group: in_group(&metadata_map),
            sender_name,
            account_owner_name,
            message_id: Some(lead.external_id.clone()),
            user_text: texts.join("\n\n"),
            now: Utc::now(),
            is_proactive: proactive,
            case_turn_key: None,
            trusted: None,
            env: setup.env,
            section_names: snapshot.section_names.clone(),
            loop_config: snapshot.loop_config.clone(),
            allowed_tools: setup.allowed_tools,
            // H8: customer turns only; a proactive/case turn never walks the customer turn graph.
            turn_graph: if proactive {
                None
            } else {
                setup.turn_graph
            },
            extra_instructions: setup.extra_instructions,
        };

        let obs_trait: Option<Arc<dyn TurnObserver>> = observer
            .as_ref()
            .map(|o| Arc::clone(o) as Arc<dyn TurnObserver>);

        let result = if let Some(ref steer_runner) = inner.steer_runner {
            let steer_src: Option<Arc<dyn SteerSource>> = if steer && !proactive {
                Some(Arc::new(DispatcherSteerSource {
                    inner: Arc::clone(inner),
                    lead: lead.clone(),
                    agent: snapshot.agent_name.clone(),
                    joined: Arc::clone(&joined_shared),
                    max_batch: inner.settings.max_batch,
                }))
            } else {
                None
            };
            steer_runner
                .run_turn_with_options(input, obs_trait, steer_src, collected)
                .await?
        } else {
            inner.runner.run_turn(input, obs_trait).await?
        };

        Ok(TurnReply::from_result(&result))
    }
    .await;

    match run_outcome {
        Ok(r) => reply = Some(r),
        Err(err) => {
            if let Some(me) = err.downcast_ref::<ModelError>() {
                error_kind = me.kind.to_string();
            } else if let Some(be) = err.downcast_ref::<BudgetSpentError>() {
                warn!(ingress_id = lead.id, reason = %be, "message not run: token budget spent");
                error_kind = "token_budget".to_string();
            } else {
                warn!(ingress_id = lead.id, error = %err, "message turn failed");
                error_kind = "error".to_string();
            }
        }
    }

    let final_joined = joined_shared.lock().await.clone();

    // Persist joined records first: mark their delivery skipped BEFORE marking done/failed
    // so `ChannelHub` never sends duplicate replies for coalesced messages.
    let reply_json = reply.as_ref().map(TurnReply::to_json);
    for rec in &final_joined {
        if rec.delivery.is_some() {
            let note = format!("answered together with message {}", lead.id);
            if let Err(err) = inner
                .ingress
                .finish_delivery(rec.id, DELIVERY_SKIPPED, Some(&note))
                .await
            {
                warn!(ingress_id = rec.id, error = %err, "failed to skip delivery on joined record");
            }
        }
        persist_end(inner, rec.id, reply_json.as_ref(), &error_kind).await;
    }
    persist_end(inner, lead.id, reply_json.as_ref(), &error_kind).await;

    inner.tracker.finish(lead.id);

    // Release waiters, close observers, and notify finished listeners.
    let listeners: Vec<FinishedListener> = {
        let mut st = inner.state.lock().expect("dispatcher state poisoned");
        for rec in final_joined.iter().chain(std::iter::once(&lead)) {
            if let Some(watching) = st.observers.remove(&rec.id) {
                watching.close();
            }
            if let Some(notify) = st.finished.remove(&rec.id) {
                notify.notify_waiters();
            }
        }
        st.listeners.clone()
    };

    if let Some(obs) = observer {
        obs.close();
    }

    for listener in listeners {
        listener(&lead);
    }
}

async fn persist_end(
    inner: &Arc<DispatcherInner>,
    ingress_id: i64,
    reply_json: Option<&serde_json::Value>,
    error_kind: &str,
) {
    let res = match reply_json {
        Some(val) => inner.ingress.mark_done(&[ingress_id], Some(val), None).await,
        None => inner.ingress.mark_failed(&[ingress_id], error_kind).await,
    };
    if let Err(err) = res {
        warn!(ingress_id, error = %err, "failed to persist turn outcome to ingress store");
    }
}
