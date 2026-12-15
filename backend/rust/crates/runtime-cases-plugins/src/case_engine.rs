//! The case engine: wakes cases, runs their nodes, enforces hard limits, and logs every transition.
//!
//! Port of `agent_app/cases/engine.py`, backed by `runtime_store::PostgresCaseStore` and
//! `core_loop::cases` pure rules & steering tools (`case_done`, `case_wait_until`).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::Duration as StdDuration;

use agent_proto::{
    in_group, CaseDecision, CaseNode, CaseRecord, CaseServicePort, CaseSpec, CaseStatus,
    InboundMessage, ProactiveSender, ToolHandler, TriggerKind, WaitFor, PROACTIVE,
};
use anyhow::{anyhow, bail};
use async_trait::async_trait;
use chrono::{DateTime, Duration, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use core_loop::cases::{
    after_error, apply, blocked, decision_from_json, decision_to_json, make_case_tools,
    new_record, parse_turn_message_id, turn_message_id, turn_text_for_node, validate_decision,
    MAX_REASON_CHARS,
};
use runtime_store::{CaseEventRow, CasesConfig, PostgresCaseStore, PostgresSessionLocks, SessionBusyError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::sync::Notify;
use tracing::{error, warn};

pub const NO_CASE: &str =
    "There is no case running in this chat: case tools work only during a case's turn.";
pub const MOVED_ON: &str =
    "This case has moved on since this turn began; nothing was changed.";
pub const TRY_PREFIX: &str = "case-try:";
pub const CASE_LOCK_NAME: &str = "cases";

pub const DEFAULT_TICK_S: f64 = 5.0;
pub const DEFAULT_PER_PASS: i64 = 20;
pub const DEFAULT_MAX_NODES_PER_PASS: usize = 10;
pub const DEFAULT_ERROR_RETRY_SECS: i64 = 300;

/// Resolves `(channel, conversation_id) -> session_id` for a chat.
#[async_trait]
pub trait SessionResolver: Send + Sync {
    async fn session_for(&self, channel: &str, conversation_id: &str) -> anyhow::Result<String>;
}

pub type BoxSessionFuture = Pin<Box<dyn Future<Output = anyhow::Result<String>> + Send>>;

/// Closure adapter implementing [`SessionResolver`].
pub struct FnSessionResolver<F> {
    f: F,
}

impl<F> FnSessionResolver<F>
where
    F: Fn(String, String) -> BoxSessionFuture + Send + Sync,
{
    pub fn new(f: F) -> Self {
        Self { f }
    }
}

#[async_trait]
impl<F> SessionResolver for FnSessionResolver<F>
where
    F: Fn(String, String) -> BoxSessionFuture + Send + Sync,
{
    async fn session_for(&self, channel: &str, conversation_id: &str) -> anyhow::Result<String> {
        (self.f)(channel.to_string(), conversation_id.to_string()).await
    }
}

/// Provider of registered case specs: `kind -> (plugin_name, Arc<CaseSpec>)`.
pub type CaseSpecsProvider = Arc<dyn Fn() -> HashMap<String, (String, Arc<CaseSpec>)> + Send + Sync>;

/// Provider of the current agent's `CasesConfig` (`enabled`, `per_person_per_day`).
pub type CasesConfigProvider = Arc<dyn Fn() -> CasesConfig + Send + Sync>;

/// Provider of the agent's current IANA timezone.
pub type TimezoneProvider = Arc<dyn Fn() -> Tz + Send + Sync>;

/// Clock provider for deterministic or live UTC timestamps.
pub type ClockFn = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

#[derive(Debug, Clone)]
pub struct CaseEngineSettings {
    pub tick_s: f64,
    pub per_pass: i64,
    pub max_nodes_per_pass: usize,
    pub error_retry: Duration,
}

impl Default for CaseEngineSettings {
    fn default() -> Self {
        Self {
            tick_s: DEFAULT_TICK_S,
            per_pass: DEFAULT_PER_PASS,
            max_nodes_per_pass: DEFAULT_MAX_NODES_PER_PASS,
            error_retry: Duration::seconds(DEFAULT_ERROR_RETRY_SECS),
        }
    }
}

/// Outcome of an admin's "send a test now" (`POST /v1/admin/cases/{id}/try`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TryOutcome {
    pub sent: bool,
    pub why: String,
}

impl TryOutcome {
    pub fn sent() -> Self {
        Self {
            sent: true,
            why: String::new(),
        }
    }

    pub fn blocked(why: impl Into<String>) -> Self {
        Self {
            sent: false,
            why: why.into(),
        }
    }
}

#[derive(Default)]
struct EngineAttachments {
    proactive: Option<Arc<dyn ProactiveSender>>,
    session_for: Option<Arc<dyn SessionResolver>>,
}

/// Orchestrates multi-turn durable cases on top of [`PostgresCaseStore`] and `core_loop::cases`.
pub struct CaseEngine {
    store: PostgresCaseStore,
    tenant_id: String,
    agent: String,
    specs: CaseSpecsProvider,
    config: CasesConfigProvider,
    zone: TimezoneProvider,
    clock: ClockFn,
    pub settings: CaseEngineSettings,
    locks: Option<PostgresSessionLocks>,
    attached: RwLock<EngineAttachments>,
    nudge: Notify,
}

impl CaseEngine {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: PostgresCaseStore,
        tenant_id: impl Into<String>,
        agent: impl Into<String>,
        specs: CaseSpecsProvider,
        config: CasesConfigProvider,
        zone: TimezoneProvider,
        settings: Option<CaseEngineSettings>,
        locks: Option<PostgresSessionLocks>,
    ) -> Self {
        Self {
            store,
            tenant_id: tenant_id.into(),
            agent: agent.into(),
            specs,
            config,
            zone,
            clock: Arc::new(Utc::now),
            settings: settings.unwrap_or_default(),
            locks,
            attached: RwLock::new(EngineAttachments::default()),
            nudge: Notify::new(),
        }
    }

    pub fn with_clock(mut self, clock: ClockFn) -> Self {
        self.clock = clock;
        self
    }

    pub fn store(&self) -> &PostgresCaseStore {
        &self.store
    }

    /// Attaches the proactive sender and session resolver once the service dispatcher is live.
    pub fn attach(
        &self,
        proactive: Arc<dyn ProactiveSender>,
        session_for: Arc<dyn SessionResolver>,
    ) {
        if let Ok(mut guard) = self.attached.write() {
            guard.proactive = Some(proactive);
            guard.session_for = Some(session_for);
        }
    }

    /// Ergonomic helper for attaching an async closure as the session resolver.
    pub fn attach_fn<F, Fut>(&self, proactive: Arc<dyn ProactiveSender>, session_for: F)
    where
        F: Fn(String, String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<String>> + Send + 'static,
    {
        let resolver = Arc::new(FnSessionResolver::new(move |ch, conv| {
            Box::pin(session_for(ch, conv))
        }));
        self.attach(proactive, resolver);
    }

    /// Returns the pair of steering tools (`case_done`, `case_wait_until`) wired to this engine.
    pub fn tools(self: &Arc<Self>) -> Vec<Arc<dyn ToolHandler>> {
        make_case_tools(Arc::clone(self) as Arc<dyn CaseServicePort>)
    }

    fn proactive(&self) -> Option<Arc<dyn ProactiveSender>> {
        self.attached
            .read()
            .ok()
            .and_then(|g| g.proactive.clone())
    }

    fn session_resolver(&self) -> Option<Arc<dyn SessionResolver>> {
        self.attached
            .read()
            .ok()
            .and_then(|g| g.session_for.clone())
    }

    fn spec_for(&self, plugin: &str, kind: &str) -> anyhow::Result<Arc<CaseSpec>> {
        let all = (self.specs)();
        match all.get(kind) {
            Some((owner, spec)) if owner == plugin => Ok(Arc::clone(spec)),
            _ => bail!("plugin {plugin} has no case {kind}"),
        }
    }

    fn spec_by_kind(&self, kind: &str) -> Option<Arc<CaseSpec>> {
        (self.specs)().get(kind).map(|(_, spec)| Arc::clone(spec))
    }

    fn now(&self) -> DateTime<Utc> {
        (self.clock)()
    }

    // ========================================================================
    // Inbound customer messages
    // ========================================================================

    /// Called by the channel hub on every incoming customer message.
    /// Cases waiting in that chat either close via `stop_if` or wake on `CustomerMessage`.
    pub async fn on_inbound(&self, message: &InboundMessage) -> anyhow::Result<()> {
        if in_group(&message.metadata)
            || message.metadata.get(PROACTIVE).is_some_and(|v| v == "1")
        {
            return Ok(());
        }
        let specs = (self.specs)();
        let waiting = self
            .store
            .waiting_in_chat(&message.channel, &message.conversation_id)
            .await?;

        for record in waiting {
            let Some((_, spec)) = specs.get(&record.kind) else {
                continue;
            };
            let stop_why = spec
                .stop_if
                .as_ref()
                .and_then(|check| check(&record.state, &message.text));
            if let Some(why) = stop_why {
                self.close_record(&record, CaseStatus::Stopped, &why, "the customer wrote")
                    .await?;
            } else if wakes_on_customer(spec) {
                self.wake_record(spec, &record, Map::new(), "customer")
                    .await?;
            }
        }
        Ok(())
    }

    // ========================================================================
    // Admin helpers for `/v1/admin/cases*`
    // ========================================================================

    pub async fn list_cases(
        &self,
        status: Option<&str>,
        limit: i64,
    ) -> anyhow::Result<Vec<CaseRecord>> {
        let clamped = limit.clamp(1, 200);
        self.store.list(status, clamped).await
    }

    pub async fn get_case(&self, case_id: i64) -> anyhow::Result<Option<CaseRecord>> {
        self.store.get(case_id).await
    }

    pub async fn list_events(
        &self,
        case_id: i64,
        limit: i64,
    ) -> anyhow::Result<Vec<CaseEventRow>> {
        let clamped = limit.clamp(1, 500);
        self.store.events(case_id, clamped).await
    }

    /// Manually stops a live case from the admin API.
    pub async fn stop_case(
        &self,
        case_id: i64,
        reason: Option<&str>,
    ) -> anyhow::Result<Option<CaseRecord>> {
        let Some(record) = self.store.get(case_id).await? else {
            return Ok(None);
        };
        if !record.status.is_live() {
            return Ok(Some(record));
        }
        let why = reason
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("stopped by admin");
        let closed = self
            .close_record(&record, CaseStatus::Stopped, why, "admin")
            .await?;
        Ok(Some(closed))
    }

    /// Admin "run now": wakes a live (`open` or `waiting`) case so it runs on the next pass.
    pub async fn wake(&self, case_id: i64) -> anyhow::Result<bool> {
        let Some(record) = self.store.get(case_id).await? else {
            return Ok(false);
        };
        let Some(spec) = self.spec_by_kind(&record.kind) else {
            return Ok(false);
        };
        if !matches!(record.status, CaseStatus::Open | CaseStatus::Waiting) {
            return Ok(false);
        }
        self.wake_record(&spec, &record, Map::new(), "admin").await
    }

    /// Alias for [`CaseEngine::wake`] matching Python `wake_by_hand`.
    pub async fn wake_by_hand(&self, case_id: i64) -> anyhow::Result<bool> {
        self.wake(case_id).await
    }

    /// Admin "send a test now": runs a copy of the case on a fast-forwarded clock up to its first
    /// `Turn` node and sends that turn once using `case-try:` prefix so steering tools refuse.
    /// The persisted case record is untouched.
    pub async fn try_now(&self, case_id: i64) -> anyhow::Result<Option<TryOutcome>> {
        let Some(record) = self.store.get(case_id).await? else {
            return Ok(None);
        };
        let Some(spec) = self.spec_by_kind(&record.kind) else {
            return Ok(None);
        };
        if !matches!(record.status, CaseStatus::Open | CaseStatus::Waiting) {
            return Ok(None);
        }

        let config = (self.config)();
        let now = self.now();
        let mut copy = record.clone();
        let mut at = match record.wake_at {
            Some(w) if w > now => w,
            _ => now,
        };

        for _ in 0..self.settings.max_nodes_per_pass {
            let node = find_node(&spec, &copy.node);
            let is_turn = matches!(node, Some(CaseNode::Turn { .. }));
            let today = if is_turn {
                self.sent_today(&record.channel, &record.user_id, now)
                    .await?
            } else {
                0
            };

            let mut open_copy = copy.clone();
            open_copy.status = CaseStatus::Open;
            let block = blocked(
                &spec,
                &open_copy,
                now,
                config.enabled,
                today,
                Some(config.per_person_per_day),
                Some(self.next_day(now)),
            );

            if let Some(b) = block {
                return Ok(Some(
                    self.log_tried(&record, node.map(CaseNode::id), &b.reason)
                        .await?,
                ));
            }
            let Some(node) = node else {
                return Ok(Some(self.log_tried(&record, None, "no node").await?));
            };

            match node {
                CaseNode::Turn { .. } => {
                    return Ok(Some(
                        self.try_turn(&spec, &record, &copy, node, now).await?,
                    ));
                }
                CaseNode::Code { id, runner } => {
                    let decision = match runner.run(&copy.state, at).await {
                        Ok(dec) => dec,
                        Err(err) => {
                            return Ok(Some(
                                self.log_tried(
                                    &record,
                                    Some(id.as_str()),
                                    &format!("{id} failed ({err})"),
                                )
                                .await?,
                            ));
                        }
                    };
                    copy = match apply(&spec, &copy, &decision, at) {
                        Ok(next) => next,
                        Err(err) => {
                            return Ok(Some(
                                self.log_tried(
                                    &record,
                                    Some(id.as_str()),
                                    &format!("{id} invalid decision ({err})"),
                                )
                                .await?,
                            ));
                        }
                    };
                    if !matches!(copy.status, CaseStatus::Open | CaseStatus::Waiting) {
                        let reason = copy.end_reason.as_deref().unwrap_or("ended");
                        return Ok(Some(
                            self.log_tried(
                                &record,
                                Some(id.as_str()),
                                &format!("the case would end: {reason}"),
                            )
                            .await?,
                        ));
                    }
                    if copy.status == CaseStatus::Waiting && copy.wake_at.is_none() {
                        return Ok(Some(
                            self.log_tried(
                                &record,
                                Some(id.as_str()),
                                "the case waits for the customer",
                            )
                            .await?,
                        ));
                    }
                    if let Some(next_wake) = copy.wake_at {
                        if next_wake > at {
                            at = next_wake;
                        }
                    }
                }
            }
        }

        Ok(Some(
            self.log_tried(
                &record,
                None,
                &format!("no turn within {} steps", self.settings.max_nodes_per_pass),
            )
            .await?,
        ))
    }

    async fn try_turn(
        &self,
        spec: &CaseSpec,
        record: &CaseRecord,
        copy: &CaseRecord,
        node: &CaseNode,
        now: DateTime<Utc>,
    ) -> anyhow::Result<TryOutcome> {
        let Some(proactive) = self.proactive() else {
            return self
                .log_tried(record, Some(node.id()), "no way to reach the chat")
                .await;
        };
        let instruction = turn_text_for_node(spec, copy, node, now)
            .ok_or_else(|| anyhow!("expected turn node {}", node.id()))?;
        let msg_id = format!("{TRY_PREFIX}{}:{}", record.id, now.format("%Y%m%d%H%M%S"));
        let result = proactive
            .send_to(
                &record.channel,
                &record.conversation_id,
                &record.user_id,
                &msg_id,
                &instruction,
            )
            .await?;

        if !result.counted {
            let note = if result.note.is_empty() {
                "skip"
            } else {
                result.note.as_str()
            };
            return self
                .log_tried(
                    record,
                    Some(node.id()),
                    &format!("the agent chose not to write ({note})"),
                )
                .await;
        }
        self.store
            .log(
                record.id,
                "sent",
                Some(node.id()),
                &json!({ "by": "admin_try", "note": result.note }),
                now,
            )
            .await?;
        Ok(TryOutcome::sent())
    }

    async fn log_tried(
        &self,
        record: &CaseRecord,
        node_id: Option<&str>,
        why: &str,
    ) -> anyhow::Result<TryOutcome> {
        let at = self.now();
        self.store
            .log(
                record.id,
                "blocked",
                node_id,
                &json!({ "by": "admin_try", "why": why }),
                at,
            )
            .await?;
        Ok(TryOutcome::blocked(why))
    }

    // ========================================================================
    // Background ticker loop & pass execution
    // ========================================================================

    /// Runs the background case ticker indefinitely until the task is aborted.
    pub async fn run(&self) {
        let tick = StdDuration::from_secs_f64(self.settings.tick_s.max(0.1));
        loop {
            if let Err(err) = self.pass_once().await {
                warn!(error = %err, "case pass failed");
            }
            let _ = tokio::time::timeout(tick, self.nudge.notified()).await;
        }
    }

    /// Runs one pass of all due cases, optionally guarded by a PostgreSQL advisory lock.
    /// Returns how many due cases were visited in this pass.
    pub async fn pass_once(&self) -> anyhow::Result<usize> {
        let config = (self.config)();
        if !config.enabled || self.proactive().is_none() {
            return Ok(0);
        }

        if let Some(ref locks) = self.locks {
            let guard = match locks
                .acquire(&self.tenant_id, CASE_LOCK_NAME, Some(StdDuration::ZERO))
                .await
            {
                Ok(g) => g,
                Err(err) if err.downcast_ref::<SessionBusyError>().is_some() => {
                    return Ok(0);
                }
                Err(err) => return Err(err),
            };
            let result = self.run_due(config).await;
            if let Err(unlock_err) = guard.release().await {
                warn!(error = %unlock_err, "failed releasing cases advisory lock");
            }
            result
        } else {
            self.run_due(config).await
        }
    }

    async fn run_due(&self, config: CasesConfig) -> anyhow::Result<usize> {
        let due = self.store.due(self.now(), self.settings.per_pass).await?;
        let count = due.len();
        for record in due {
            let id = record.id;
            if let Err(err) = self.step(record, config).await {
                error!(case_id = id, error = %err, "case step failed");
            }
        }
        Ok(count)
    }

    /// Executes nodes of one case until it waits, ends, or hits `max_nodes_per_pass`.
    pub async fn step(
        &self,
        mut record: CaseRecord,
        config: CasesConfig,
    ) -> anyhow::Result<CaseRecord> {
        let Some(spec) = self.spec_by_kind(&record.kind) else {
            // Plugin is disabled: keep the case intact until the plugin is enabled again.
            return Ok(record);
        };

        for _ in 0..self.settings.max_nodes_per_pass {
            let now = self.now();
            let node = find_node(&spec, &record.node);
            let is_turn = matches!(node, Some(CaseNode::Turn { .. }));
            let today = if is_turn {
                self.sent_today(&record.channel, &record.user_id, now)
                    .await?
            } else {
                0
            };

            let block = blocked(
                &spec,
                &record,
                now,
                config.enabled,
                today,
                Some(config.per_person_per_day),
                Some(self.next_day(now)),
            );
            if let Some(b) = block {
                return self
                    .handle_blocked(&record, &b.reason, b.retry_at, now)
                    .await;
            }
            let Some(node) = node else {
                return Ok(record);
            };

            let node_id = node.id().to_string();
            let (updated_record, decision) = match self.run_node(&spec, record.clone(), node, now).await {
                Ok(pair) => pair,
                Err(err) => {
                    warn!(case_id = record.id, node = %node_id, error = %err, "case node failed");
                    return self
                        .retry_later(&spec, &record, &node_id, &err.to_string(), now)
                        .await;
                }
            };
            record = updated_record;

            let after = match apply(&spec, &record, &decision, now) {
                Ok(next) => next,
                Err(err) => {
                    return self
                        .retry_later(&spec, &record, &node_id, &err.to_string(), now)
                        .await;
                }
            };

            let saved = self.store.save(&after).await?;
            let Some(saved) = saved else {
                self.store
                    .log(
                        record.id,
                        "lost",
                        Some(&node_id),
                        &json!({ "why": "changed by another run" }),
                        now,
                    )
                    .await?;
                return Ok(record);
            };
            self.store
                .log(
                    saved.id,
                    "decision",
                    Some(&node_id),
                    &describe_decision(&decision, &saved),
                    now,
                )
                .await?;
            record = saved;
            if record.status != CaseStatus::Open {
                return Ok(record);
            }
        }

        Ok(record)
    }

    async fn run_node(
        &self,
        spec: &CaseSpec,
        mut record: CaseRecord,
        node: &CaseNode,
        now: DateTime<Utc>,
    ) -> anyhow::Result<(CaseRecord, CaseDecision)> {
        match node {
            CaseNode::Code { runner, .. } => {
                let decision = runner.run(&record.state, now).await?;
                Ok((record, decision))
            }
            CaseNode::Turn { id, .. } => {
                let proactive = self
                    .proactive()
                    .ok_or_else(|| anyhow!("no way to reach the chat"))?;
                let instruction = turn_text_for_node(spec, &record, node, now)
                    .ok_or_else(|| anyhow!("expected turn node {id}"))?;
                let turn_idx = record.turns;
                let result = proactive
                    .send_to(
                        &record.channel,
                        &record.conversation_id,
                        &record.user_id,
                        &turn_message_id(record.id, turn_idx),
                        &instruction,
                    )
                    .await?;

                let kept = self.store.pending(record.id, turn_idx).await?;
                let decision = kept
                    .as_ref()
                    .and_then(decision_from_json)
                    .unwrap_or_default();

                record.turns += 1;
                if result.counted {
                    record.proactive_sent += 1;
                    self.store
                        .log(
                            record.id,
                            "sent",
                            Some(id.as_str()),
                            &json!({ "note": result.note }),
                            now,
                        )
                        .await?;
                }
                Ok((record, decision))
            }
        }
    }

    async fn wake_record(
        &self,
        spec: &CaseSpec,
        record: &CaseRecord,
        patch: Map<String, Value>,
        why: &str,
    ) -> anyhow::Result<bool> {
        let now = self.now();
        let mut merged_state = match &record.state {
            Value::Object(map) => map.clone(),
            _ => Map::new(),
        };
        let mut patched_keys: Vec<String> = Vec::with_capacity(patch.len());
        for (k, v) in patch {
            if !spec.state_fields.is_empty() && !spec.state_fields.iter().any(|f| f == &k) {
                bail!("case {}: unknown state field {k:?}", spec.kind);
            }
            patched_keys.push(k.clone());
            merged_state.insert(k, v);
        }
        patched_keys.sort();

        let mut woken = record.clone();
        woken.state = Value::Object(merged_state);
        woken.updated_at = now;
        if record.status == CaseStatus::Waiting {
            woken.wake_at = Some(now);
        }

        let Some(saved) = self.store.save(&woken).await? else {
            return Ok(false);
        };
        self.store
            .log(
                saved.id,
                "woken",
                Some(&saved.node),
                &json!({ "by": why, "patch": patched_keys }),
                now,
            )
            .await?;
        self.nudge.notify_one();
        Ok(true)
    }

    async fn sent_today(
        &self,
        channel: &str,
        user_id: &str,
        now: DateTime<Utc>,
    ) -> anyhow::Result<i32> {
        let tz = (self.zone)();
        let start = start_of_local_day(now, tz);
        let count = self.store.sent_since(channel, user_id, start).await?;
        Ok(i32::try_from(count).unwrap_or(i32::MAX))
    }

    fn next_day(&self, now: DateTime<Utc>) -> DateTime<Utc> {
        let tz = (self.zone)();
        start_of_next_local_day(now, tz)
    }

    async fn handle_blocked(
        &self,
        record: &CaseRecord,
        reason: &str,
        retry_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> anyhow::Result<CaseRecord> {
        if reason == "disabled" {
            return Ok(record.clone());
        }
        if let Some(until) = retry_at {
            let mut waiting = record.clone();
            waiting.status = CaseStatus::Waiting;
            waiting.wait_for = Some(WaitFor::Clock);
            waiting.wake_at = Some(until);
            waiting.updated_at = now;
            if let Some(saved) = self.store.save(&waiting).await? {
                self.store
                    .log(
                        saved.id,
                        "blocked",
                        Some(&saved.node),
                        &json!({ "why": reason, "until": until.to_rfc3339() }),
                        now,
                    )
                    .await?;
                return Ok(saved);
            }
            return Ok(record.clone());
        }
        self.close_record(record, CaseStatus::Stopped, reason, "blocked")
            .await
    }

    async fn retry_later(
        &self,
        spec: &CaseSpec,
        record: &CaseRecord,
        node: &str,
        why: &str,
        now: DateTime<Utc>,
    ) -> anyhow::Result<CaseRecord> {
        let later = now + self.settings.error_retry;
        let after = after_error(spec, record, later, now);
        let saved = self.store.save(&after).await?;
        let detail = json!({
            "why": why,
            "retry_at": after.wake_at.map(|d| d.to_rfc3339()),
            "next": after.node,
            "status": after.status.as_str(),
        });
        self.store
            .log(record.id, "error", Some(node), &detail, now)
            .await?;
        Ok(saved.unwrap_or_else(|| record.clone()))
    }

    async fn close_record(
        &self,
        record: &CaseRecord,
        status: CaseStatus,
        reason: &str,
        by: &str,
    ) -> anyhow::Result<CaseRecord> {
        let now = self.now();
        let final_status = if status == CaseStatus::Done {
            CaseStatus::Done
        } else {
            CaseStatus::Stopped
        };
        let clipped: String = reason.trim().chars().take(MAX_REASON_CHARS).collect();
        let end_reason = if clipped.is_empty() {
            final_status.as_str().to_string()
        } else {
            clipped
        };

        let mut closed = record.clone();
        closed.status = final_status;
        closed.end_reason = Some(end_reason);
        closed.wait_for = None;
        closed.wake_at = None;
        closed.closed_at = Some(now);
        closed.updated_at = now;

        if let Some(saved) = self.store.save(&closed).await? {
            self.store
                .log(
                    saved.id,
                    "stopped",
                    Some(&saved.node),
                    &json!({ "why": reason, "by": by }),
                    now,
                )
                .await?;
            return Ok(saved);
        }
        Ok(record.clone())
    }
}

#[async_trait]
impl CaseServicePort for CaseEngine {
    async fn open_for(
        &self,
        plugin: &str,
        kind: &str,
        key: &str,
        channel: &str,
        conversation_id: &str,
        user_id: &str,
        state: Value,
    ) -> anyhow::Result<CaseRecord> {
        let spec = self.spec_for(plugin, kind)?;
        let session_resolver = self
            .session_resolver()
            .ok_or_else(|| anyhow!("the case engine is not attached to the service yet"))?;
        let session_id = session_resolver
            .session_for(channel, conversation_id)
            .await?;
        let now = self.now();
        let record = new_record(
            &spec,
            &self.tenant_id,
            &self.agent,
            plugin,
            key,
            channel,
            conversation_id,
            user_id,
            &session_id,
            state,
            now,
        );
        let (stored, created) = self.store.open(plugin, &record).await?;
        if created {
            self.store
                .log(
                    stored.id,
                    "opened",
                    Some(&stored.node),
                    &json!({ "goal": stored.goal }),
                    now,
                )
                .await?;
            self.nudge.notify_one();
        }
        Ok(stored)
    }

    async fn wake_for(
        &self,
        plugin: &str,
        kind: &str,
        key: &str,
        patch: Option<Map<String, Value>>,
    ) -> anyhow::Result<bool> {
        let spec = self.spec_for(plugin, kind)?;
        let Some(record) = self.store.live(kind, key).await? else {
            return Ok(false);
        };
        self.wake_record(&spec, &record, patch.unwrap_or_default(), "event")
            .await
    }

    async fn get_for(
        &self,
        plugin: &str,
        kind: &str,
        key: &str,
    ) -> anyhow::Result<Option<CaseRecord>> {
        let _ = self.spec_for(plugin, kind)?;
        self.store.live(kind, key).await
    }

    async fn room_today(
        &self,
        plugin: &str,
        kind: &str,
        channel: &str,
        user_id: &str,
    ) -> anyhow::Result<i32> {
        let spec = self.spec_for(plugin, kind)?;
        let cap = spec
            .budget
            .per_person_per_day
            .min((self.config)().per_person_per_day);
        let sent = self.sent_today(channel, user_id, self.now()).await?;
        Ok((cap - sent).max(0))
    }

    async fn record_pending_decision(
        &self,
        case_id: i64,
        turn_key: &str,
        decision: CaseDecision,
    ) -> anyhow::Result<()> {
        validate_decision(&decision)?;
        let Some((parsed_id, turn)) = parse_turn_key(turn_key) else {
            bail!("{NO_CASE}");
        };
        if parsed_id != case_id {
            bail!("{NO_CASE}");
        }
        let Some(record) = self.store.get(case_id).await? else {
            bail!("{MOVED_ON}");
        };
        let decision_json = decision_to_json(&decision);
        let kept = self
            .store
            .set_pending(
                case_id,
                turn,
                &record.channel,
                &record.conversation_id,
                &decision_json,
            )
            .await?;
        if !kept {
            bail!("{MOVED_ON}");
        }
        Ok(())
    }
}

/// Formats a [`CaseRecord`] into the JSON object returned by `/v1/admin/cases*`.
pub fn case_to_json(record: &CaseRecord) -> Value {
    json!({
        "id": record.id,
        "kind": record.kind,
        "key": record.key,
        "channel": record.channel,
        "conversation_id": record.conversation_id,
        "goal": record.goal,
        "status": record.status.as_str(),
        "node": record.node,
        "state": record.state,
        "wait_for": record.wait_for.map(|w| w.as_str()),
        "wake_at": record.wake_at.map(|d| d.to_rfc3339()),
        "deadline": record.deadline.map(|d| d.to_rfc3339()),
        "turns": record.turns,
        "proactive_sent": record.proactive_sent,
        "end_reason": record.end_reason,
        "created_at": record.created_at.to_rfc3339(),
        "updated_at": record.updated_at.to_rfc3339(),
        "closed_at": record.closed_at.map(|d| d.to_rfc3339()),
    })
}

fn find_node<'a>(spec: &'a CaseSpec, node_id: &str) -> Option<&'a CaseNode> {
    spec.nodes.iter().find(|n| n.id() == node_id)
}

fn wakes_on_customer(spec: &CaseSpec) -> bool {
    spec.triggers
        .iter()
        .any(|t| t.kind == TriggerKind::CustomerMessage)
}

fn parse_turn_key(raw: &str) -> Option<(i64, i32)> {
    if let Some(pair) = parse_turn_message_id(Some(raw)) {
        return Some(pair);
    }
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

fn start_of_local_day(now: DateTime<Utc>, tz: Tz) -> DateTime<Utc> {
    let local = now.with_timezone(&tz);
    let naive_midnight = local.date_naive().and_time(NaiveTime::MIN);
    tz.from_local_datetime(&naive_midnight)
        .earliest()
        .or_else(|| tz.from_local_datetime(&naive_midnight).latest())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or(now)
}

fn start_of_next_local_day(now: DateTime<Utc>, tz: Tz) -> DateTime<Utc> {
    let local = now.with_timezone(&tz);
    let Some(tomorrow) = local.date_naive().succ_opt() else {
        return now + Duration::days(1);
    };
    let naive_midnight = tomorrow.and_time(NaiveTime::MIN);
    tz.from_local_datetime(&naive_midnight)
        .earliest()
        .or_else(|| tz.from_local_datetime(&naive_midnight).latest())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|| now + Duration::days(1))
}

fn describe_decision(decision: &CaseDecision, after: &CaseRecord) -> Value {
    let mut patched: Vec<&str> = decision.patch.keys().map(String::as_str).collect();
    patched.sort_unstable();
    let note: String = decision.note.chars().take(MAX_REASON_CHARS).collect();
    json!({
        "status": after.status.as_str(),
        "next": after.node,
        "wait_for": after.wait_for.map(|w| w.as_str()),
        "wake_at": after.wake_at.map(|d| d.to_rfc3339()),
        "end_reason": after.end_reason,
        "note": note,
        "patched": patched,
    })
}
