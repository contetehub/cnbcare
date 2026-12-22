//! Channel hub: implements `agent_proto::ChannelHost` and
//! `agent_proto::ChannelReceiver`.
//!
//! Manages enabled `ChannelAdapter`s, feeds inbound messages into `Dispatcher`,
//! broadcasts `ObservedMessage` to every `MessageObserver` with a 10s per-observer timeout,
//! shows periodic typing indicators while turns run, formats/splits outbound replies via
//! `prepare` + `split_reply`, paces parts, and retries failed deliveries with backoff.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};

use agent_proto::{
    in_group, split_reply, valid_channel_name, ChannelAdapter, ChannelHost, ChannelReceiver,
    ChannelSendError, InboundMessage, IngressRow, MessageObserver, ObservedMessage, Origin,
    OutboundCheckInput, OutboundDecision, OutboundMessage, ServiceHub,
};
use anyhow::bail;
use async_trait::async_trait;
use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use tokio::sync::{watch, Semaphore};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::dispatcher::Dispatcher;
use crate::ingress::{
    extract_metadata_map, extract_reply, is_finished, is_proactive, DELIVERY_FAILED,
    DELIVERY_SENT, DELIVERY_SKIPPED, STATUS_DONE,
};

pub const MAX_INBOUND_CHARS: usize = 8000;
pub const MAX_ERROR_CHARS: usize = 500;
pub const CLOSE_GRACE_S: f64 = 5.0;
pub const SKIP_REPLY: &str = "SKIP";
pub const OBSERVER_TIMEOUT_S: f64 = 10.0;
pub const RESERVED_CHANNELS: &[&str] = &["http", "cli"];

pub type ChannelsProvider = Arc<dyn Fn() -> Vec<(String, Arc<dyn ChannelAdapter>)> + Send + Sync>;
pub type ObserversProvider = Arc<dyn Fn() -> Vec<Arc<dyn MessageObserver>> + Send + Sync>;
pub type RefreshHook =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>> + Send + Sync>;
pub type HeardHook = Arc<
    dyn Fn(InboundMessage) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>>
        + Send
        + Sync,
>;
pub type FailureReplyProvider = Arc<dyn Fn() -> String + Send + Sync>;

fn skip_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^\s*SKIP\b").expect("valid skip regex"))
}

/// Returns `true` when the agent's reply to a proactive turn begins with `SKIP` (any case).
pub fn is_skip(text: &str) -> bool {
    skip_regex().is_match(text)
}

fn describe_error(err: &str) -> String {
    err.chars().take(MAX_ERROR_CHARS).collect()
}

fn uniform_delay_s(min_s: f64, max_s: f64) -> f64 {
    if max_s <= 0.0 || max_s <= min_s {
        return min_s.max(0.0);
    }
    let bytes = *Uuid::new_v4().as_bytes();
    let sample = u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]);
    let frac = (sample as f64) / (u64::MAX as f64);
    min_s + frac * (max_s - min_s)
}

#[derive(Debug, Clone)]
pub struct DeliverySettings {
    pub tick_s: f64,
    pub max_attempts: i32,
    pub backoff_s: Vec<f64>,
    pub send_timeout_s: f64,
    pub stale_s: f64,
    pub start_timeout_s: f64,
    pub start_retry_s: f64,
    pub max_concurrent: usize,
    pub batch: usize,
    pub typing_every_s: f64,
    pub typing_max_s: f64,
    pub reply_delay_min_s: f64,
    pub reply_delay_max_s: f64,
}

impl Default for DeliverySettings {
    fn default() -> Self {
        Self {
            tick_s: 2.0,
            max_attempts: 4,
            backoff_s: vec![2.0, 10.0, 60.0],
            send_timeout_s: 30.0,
            stale_s: 120.0,
            start_timeout_s: 30.0,
            start_retry_s: 30.0,
            max_concurrent: 4,
            batch: 50,
            typing_every_s: 4.0,
            typing_max_s: 300.0,
            reply_delay_min_s: 0.0,
            reply_delay_max_s: 0.0,
        }
    }
}

impl DeliverySettings {
    /// Service default (`PACED_DELIVERY`): targets ~4.5–5.0s total reply latency from message
    /// receipt with 16 concurrent slots.
    pub fn paced() -> Self {
        Self {
            reply_delay_min_s: 4.5,
            reply_delay_max_s: 5.0,
            max_concurrent: 16,
            ..Self::default()
        }
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        if self.reply_delay_min_s < 0.0 || self.reply_delay_max_s < self.reply_delay_min_s {
            bail!("invalid reply delay: need 0 <= min <= max");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelStatus {
    pub name: String,
    pub running: bool,
    pub error: Option<String>,
    pub max_text_chars: Option<usize>,
    pub markdown: bool,
}

#[derive(Clone)]
struct RegisteredChannel {
    plugin: String,
    adapter: Arc<dyn ChannelAdapter>,
}

struct HubState {
    /// Explicitly registered channels via `ChannelHost::register_channel`.
    registered: HashMap<String, RegisteredChannel>,
    /// Currently started adapters keyed by channel name.
    running: HashMap<String, Arc<dyn ChannelAdapter>>,
    /// Startup error message per channel name.
    errors: HashMap<String, String>,
    /// Earliest time to retry starting a failed channel.
    retry_at: HashMap<String, Instant>,
    /// Registered static `MessageObserver` instances.
    observers: Vec<Arc<dyn MessageObserver>>,
    /// Ingress IDs currently scheduled for delivery.
    inflight: HashSet<i64>,
    /// Active delivery task handles keyed by task id.
    tasks: HashMap<u64, JoinHandle<()>>,
    /// Active ingress IDs waiting for reply per `(channel, conversation_id)` for typing loop.
    typing: HashMap<(String, String), HashSet<i64>>,
    /// Active typing indicator tasks per `(channel, conversation_id)`.
    typing_tasks: HashMap<(String, String), JoinHandle<()>>,
}

impl Default for HubState {
    fn default() -> Self {
        Self {
            registered: HashMap::new(),
            running: HashMap::new(),
            errors: HashMap::new(),
            retry_at: HashMap::new(),
            observers: Vec::new(),
            inflight: HashSet::new(),
            tasks: HashMap::new(),
            typing: HashMap::new(),
            typing_tasks: HashMap::new(),
        }
    }
}

struct HubInner {
    dispatcher: Dispatcher,
    settings: DeliverySettings,
    channels_provider: Option<ChannelsProvider>,
    observers_provider: Option<ObserversProvider>,
    refresh: Option<RefreshHook>,
    heard: Option<HeardHook>,
    failure_reply: FailureReplyProvider,
    services: Option<Arc<ServiceHub>>,
    slots: Arc<Semaphore>,
    next_task_id: AtomicU64,
    state: StdMutex<HubState>,
}

pub struct ChannelHubBuilder {
    dispatcher: Dispatcher,
    settings: DeliverySettings,
    channels_provider: Option<ChannelsProvider>,
    observers_provider: Option<ObserversProvider>,
    refresh: Option<RefreshHook>,
    heard: Option<HeardHook>,
    failure_reply: FailureReplyProvider,
    services: Option<Arc<ServiceHub>>,
}

impl ChannelHubBuilder {
    pub fn new(dispatcher: Dispatcher) -> Self {
        let live = dispatcher.live().clone();
        Self {
            dispatcher,
            settings: DeliverySettings::default(),
            channels_provider: None,
            observers_provider: None,
            refresh: None,
            heard: None,
            failure_reply: Arc::new(move || live.current().failure_reply),
            services: None,
        }
    }

    pub fn settings(mut self, settings: DeliverySettings) -> Self {
        self.settings = settings;
        self
    }

    pub fn channels_provider(mut self, provider: ChannelsProvider) -> Self {
        self.channels_provider = Some(provider);
        self
    }

    pub fn observers_provider(mut self, provider: ObserversProvider) -> Self {
        self.observers_provider = Some(provider);
        self
    }

    pub fn refresh_hook(mut self, hook: RefreshHook) -> Self {
        self.refresh = Some(hook);
        self
    }

    pub fn heard_hook(mut self, hook: HeardHook) -> Self {
        self.heard = Some(hook);
        self
    }

    pub fn failure_reply(mut self, provider: FailureReplyProvider) -> Self {
        self.failure_reply = provider;
        self
    }

    pub fn services(mut self, services: Arc<ServiceHub>) -> Self {
        self.services = Some(services);
        self
    }

    pub fn build(self) -> anyhow::Result<ChannelHub> {
        self.settings.validate()?;
        let slots = Arc::new(Semaphore::new(self.settings.max_concurrent.max(1)));
        let dispatcher = self.dispatcher.clone();
        let hub = ChannelHub {
            inner: Arc::new(HubInner {
                dispatcher: self.dispatcher,
                settings: self.settings,
                channels_provider: self.channels_provider,
                observers_provider: self.observers_provider,
                refresh: self.refresh,
                heard: self.heard,
                failure_reply: self.failure_reply,
                services: self.services,
                slots,
                next_task_id: AtomicU64::new(1),
                state: StdMutex::new(HubState::default()),
            }),
        };

        let hub_for_cb = hub.clone();
        dispatcher.on_finished(Arc::new(move |record: &IngressRow| {
            hub_for_cb.on_record_finished(record);
        }));

        Ok(hub)
    }
}

/// Manages active `ChannelAdapter`s, inbound message dispatch, `MessageObserver` fanout
/// (10s timeout), typing indicators, and paced/retried outbound reply delivery.
#[derive(Clone)]
pub struct ChannelHub {
    inner: Arc<HubInner>,
}

impl ChannelHub {
    pub fn builder(dispatcher: Dispatcher) -> ChannelHubBuilder {
        ChannelHubBuilder::new(dispatcher)
    }

    pub fn new(dispatcher: Dispatcher, settings: DeliverySettings) -> anyhow::Result<Self> {
        ChannelHubBuilder::new(dispatcher)
            .settings(settings)
            .build()
    }

    pub fn settings(&self) -> &DeliverySettings {
        &self.inner.settings
    }

    pub fn dispatcher(&self) -> &Dispatcher {
        &self.inner.dispatcher
    }

    /// Registers a `MessageObserver` to receive all `ObservedMessage` notifications.
    pub fn add_observer(&self, observer: Arc<dyn MessageObserver>) {
        let mut st = self.inner.state.lock().expect("channel hub state poisoned");
        st.observers.push(observer);
    }

    /// Clears all statically added `MessageObserver`s.
    pub fn clear_observers(&self) {
        let mut st = self.inner.state.lock().expect("channel hub state poisoned");
        st.observers.clear();
    }

    /// Sorted names of currently running channels.
    pub fn running(&self) -> Vec<String> {
        let st = self.inner.state.lock().expect("channel hub state poisoned");
        let mut names: Vec<String> = st.running.keys().cloned().collect();
        names.sort();
        names
    }

    /// Snapshot of every known (registered/provided/running) channel for `/v1/admin/channels`.
    pub fn status(&self) -> Vec<ChannelStatus> {
        let wanted = self.collect_wanted();
        let st = self.inner.state.lock().expect("channel hub state poisoned");
        let mut combined: BTreeMap<String, Arc<dyn ChannelAdapter>> = BTreeMap::new();
        for (name, reg) in wanted {
            combined.insert(name, reg.adapter);
        }
        for (name, adapter) in &st.running {
            combined.insert(name.clone(), Arc::clone(adapter));
        }

        combined
            .into_iter()
            .map(|(name, adapter)| {
                let caps = adapter.capabilities();
                ChannelStatus {
                    running: st.running.contains_key(&name),
                    error: st.errors.get(&name).cloned(),
                    max_text_chars: caps.max_text_chars,
                    markdown: caps.markdown,
                    name,
                }
            })
            .collect()
    }

    fn collect_wanted(&self) -> HashMap<String, RegisteredChannel> {
        let mut map = {
            let st = self.inner.state.lock().expect("channel hub state poisoned");
            st.registered.clone()
        };
        if let Some(ref provider) = self.inner.channels_provider {
            for (plugin, adapter) in provider() {
                let name = adapter.name().to_string();
                map.entry(name)
                    .or_insert(RegisteredChannel { plugin, adapter });
            }
        }
        map
    }

    /// Starts wanted channels and stops channels that were removed or replaced.
    pub async fn sync(&self) {
        let wanted = self.collect_wanted();

        let to_stop: Vec<(String, Arc<dyn ChannelAdapter>)> = {
            let st = self.inner.state.lock().expect("channel hub state poisoned");
            st.running
                .iter()
                .filter(|(name, running_adapter)| match wanted.get(*name) {
                    Some(reg) => !Arc::ptr_eq(&reg.adapter, running_adapter),
                    None => true,
                })
                .map(|(name, adapter)| (name.clone(), Arc::clone(adapter)))
                .collect()
        };

        for (name, adapter) in to_stop {
            self.stop_adapter(&name, adapter).await;
        }

        let to_start: Vec<(String, Arc<dyn ChannelAdapter>)> = {
            let now = Instant::now();
            let mut st = self.inner.state.lock().expect("channel hub state poisoned");
            st.errors.retain(|name, _| wanted.contains_key(name));
            st.retry_at.retain(|name, _| wanted.contains_key(name));
            wanted
                .into_iter()
                .filter(|(name, _)| {
                    !st.running.contains_key(name)
                        && st.retry_at.get(name).is_none_or(|&at| now >= at)
                })
                .map(|(name, reg)| (name, reg.adapter))
                .collect()
        };

        let start_timeout = Duration::from_secs_f64(self.inner.settings.start_timeout_s.max(1.0));
        let retry_delay = Duration::from_secs_f64(self.inner.settings.start_retry_s.max(0.5));

        for (name, adapter) in to_start {
            // Wire typing signal notification into Dispatcher::note_typing.
            let disp_for_typing = self.inner.dispatcher.clone();
            let ch_name = name.clone();
            adapter.set_typing_notify(Arc::new(move |conversation_id: String| {
                disp_for_typing.note_typing(&ch_name, &conversation_id);
            }));

            let receiver: Arc<dyn ChannelReceiver> = Arc::new(BoundChannelReceiver {
                hub: self.clone(),
                channel_name: name.clone(),
                adapter: Arc::clone(&adapter),
            });

            match tokio::time::timeout(start_timeout, adapter.start(receiver)).await {
                Ok(Ok(())) => {
                    let mut st = self.inner.state.lock().expect("channel hub state poisoned");
                    st.running.insert(name.clone(), adapter);
                    st.errors.remove(&name);
                    st.retry_at.remove(&name);
                    info!(channel = %name, "channel started");
                }
                Ok(Err(err)) => {
                    let msg = describe_error(&err.to_string());
                    let mut st = self.inner.state.lock().expect("channel hub state poisoned");
                    st.errors.insert(name.clone(), msg);
                    st.retry_at.insert(name.clone(), Instant::now() + retry_delay);
                    warn!(channel = %name, error = %err, "channel did not start");
                }
                Err(_) => {
                    let mut st = self.inner.state.lock().expect("channel hub state poisoned");
                    st.errors
                        .insert(name.clone(), "channel start timed out".to_string());
                    st.retry_at.insert(name.clone(), Instant::now() + retry_delay);
                    warn!(channel = %name, "channel start timed out");
                }
            }
        }
    }

    /// Queries due deliveries for all running channels and schedules delivery tasks.
    pub async fn schedule_due(&self) -> anyhow::Result<()> {
        let channels = self.running();
        if channels.is_empty() {
            return Ok(());
        }
        let agent = self.inner.dispatcher.agent_name();
        let due = self
            .inner
            .dispatcher
            .ingress_backend()
            .due_deliveries(
                self.inner.dispatcher.tenant_id(),
                &agent,
                &channels,
                self.inner.settings.stale_s,
                self.inner.settings.batch as i64,
            )
            .await?;
        for record in due {
            self.schedule_delivery(record.id);
        }
        Ok(())
    }

    /// One maintenance cycle: optional plugin refresh, sync adapters, and schedule due replies.
    pub async fn tick(&self) {
        if let Some(ref refresh) = self.inner.refresh {
            if let Err(err) = refresh().await {
                warn!(error = %err, "plugin refresh failed before channel tick");
            }
        }
        self.sync().await;
        if let Err(err) = self.schedule_due().await {
            warn!(error = %err, "scheduling due deliveries failed");
        }
    }

    /// Background tick loop running until `shutdown` signals `true` or closes.
    pub async fn run(&self, mut shutdown: watch::Receiver<bool>) {
        let interval = Duration::from_secs_f64(self.inner.settings.tick_s.max(0.1));
        loop {
            if *shutdown.borrow() {
                break;
            }
            self.tick().await;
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

    /// Lets in-flight sends finish for `grace`, cancels remaining tasks, and stops every adapter.
    pub async fn close(&self, grace: Duration) {
        let (typing_handles, delivery_handles): (Vec<JoinHandle<()>>, Vec<JoinHandle<()>>) = {
            let mut st = self.inner.state.lock().expect("channel hub state poisoned");
            let typing = st.typing_tasks.drain().map(|(_, h)| h).collect();
            st.typing.clear();
            let tasks = st.tasks.drain().map(|(_, h)| h).collect();
            (typing, tasks)
        };

        for h in typing_handles {
            h.abort();
        }

        if !delivery_handles.is_empty() {
            let mut abort_handles = Vec::with_capacity(delivery_handles.len());
            let mut join_futs = Vec::with_capacity(delivery_handles.len());
            for h in delivery_handles {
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

        let running_adapters: Vec<(String, Arc<dyn ChannelAdapter>)> = {
            let st = self.inner.state.lock().expect("channel hub state poisoned");
            st.running
                .iter()
                .map(|(k, v)| (k.clone(), Arc::clone(v)))
                .collect()
        };

        for (name, adapter) in running_adapters {
            self.stop_adapter(&name, adapter).await;
        }
    }

    /// Delivers the reply for `ingress_id` if due, resuming from `delivered_parts`.
    /// Returns `Ok(true)` when delivery settled (`sent`/`skipped`/`failed`) and `Ok(false)`
    /// when not due or deferred for retry.
    pub async fn deliver(&self, ingress_id: i64) -> anyhow::Result<bool> {
        let settings = &self.inner.settings;
        let ingress = self.inner.dispatcher.ingress_backend();
        let tenant_id = self.inner.dispatcher.tenant_id();
        let agent = self.inner.dispatcher.agent_name();

        let Some(record) = ingress
            .claim_delivery(tenant_id, &agent, ingress_id, settings.stale_s)
            .await?
        else {
            return Ok(false);
        };

        let adapter = {
            let st = self.inner.state.lock().expect("channel hub state poisoned");
            st.running.get(&record.channel).cloned()
        };
        let Some(adapter) = adapter else {
            ingress
                .retry_delivery(record.id, "the channel is not running", settings.tick_s)
                .await?;
            return Ok(false);
        };

        let proactive = is_proactive(&record);
        let raw_text = if record.status == STATUS_DONE {
            if let Some(reply) = extract_reply(&record) {
                if proactive && is_skip(&reply.text) {
                    ingress
                        .finish_delivery(
                            record.id,
                            DELIVERY_SKIPPED,
                            Some("the agent chose not to write"),
                        )
                        .await?;
                    return Ok(true);
                }
                reply.text
            } else if proactive {
                let note = format!(
                    "no reply: {}",
                    record.error_kind.as_deref().unwrap_or(&record.status)
                );
                ingress
                    .finish_delivery(record.id, DELIVERY_SKIPPED, Some(&note))
                    .await?;
                return Ok(true);
            } else {
                let fallback = (self.inner.failure_reply)().trim().to_string();
                if fallback.is_empty() {
                    let note = format!(
                        "no reply: {}",
                        record.error_kind.as_deref().unwrap_or(&record.status)
                    );
                    ingress
                        .finish_delivery(record.id, DELIVERY_SKIPPED, Some(&note))
                        .await?;
                    return Ok(true);
                }
                fallback
            }
        } else if proactive {
            let note = format!(
                "no reply: {}",
                record.error_kind.as_deref().unwrap_or(&record.status)
            );
            ingress
                .finish_delivery(record.id, DELIVERY_SKIPPED, Some(&note))
                .await?;
            return Ok(true);
        } else {
            let fallback = (self.inner.failure_reply)().trim().to_string();
            if fallback.is_empty() {
                let note = format!(
                    "no reply: {}",
                    record.error_kind.as_deref().unwrap_or(&record.status)
                );
                ingress
                    .finish_delivery(record.id, DELIVERY_SKIPPED, Some(&note))
                    .await?;
                return Ok(true);
            }
            fallback
        };

        let Some(prepared) = adapter.prepare(&raw_text) else {
            ingress
                .finish_delivery(
                    record.id,
                    DELIVERY_SKIPPED,
                    Some("the channel refused the reply"),
                )
                .await?;
            return Ok(true);
        };

        let parts = split_reply(&prepared, adapter.capabilities().max_text_chars);
        if parts.is_empty() {
            ingress
                .finish_delivery(record.id, DELIVERY_SKIPPED, Some("empty reply"))
                .await?;
            return Ok(true);
        }

        let metadata = extract_metadata_map(&record.metadata);

        if record.delivered_parts == 0
            && record.status == STATUS_DONE
            && !proactive
            && !RESERVED_CHANNELS.contains(&record.channel.as_str())
        {
            if let Some(policy) = self.inner.services.as_ref().and_then(|s| s.persona_policy()) {
                let sender_name = metadata
                    .get("sender_name")
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty() && *s != "Người dùng")
                    .unwrap_or("")
                    .to_string();
                let check = OutboundCheckInput {
                    ingress_id: Some(record.id),
                    channel: record.channel.clone(),
                    conversation_id: record.conversation_id.clone(),
                    user_id: record.user_id.clone(),
                    sender_name,
                    is_group: in_group(&metadata),
                    inbound_text: record.text.clone(),
                    reply_text: prepared.clone(),
                };
                if let OutboundDecision::Hold { draft_id, reason } =
                    policy.evaluate_outbound(&check).await
                {
                    let note = describe_error(&format!("held_for_approval:{draft_id}: {reason}"));
                    ingress
                        .finish_delivery(record.id, DELIVERY_SKIPPED, Some(&note))
                        .await?;
                    return Ok(true);
                }
            }
        }

        let send_timeout = Duration::from_secs_f64(settings.send_timeout_s.max(1.0));
        let start_index = (record.delivered_parts.max(0) as usize).min(parts.len());

        for (offset, part_text) in parts[start_index..].iter().enumerate() {
            let index = start_index + offset;
            let raw_delay = uniform_delay_s(settings.reply_delay_min_s, settings.reply_delay_max_s);
            let pause = if raw_delay <= 0.0 {
                0.0
            } else if index == 0 {
                let elapsed_s = (Utc::now() - record.received_at)
                    .num_milliseconds()
                    .max(0) as f64
                    / 1000.0;
                (raw_delay - elapsed_s).max(0.0)
            } else {
                raw_delay.min(1.0)
            };
            if pause > 0.0 {
                tokio::time::sleep(Duration::from_secs_f64(pause)).await;
            }
            let outbound = OutboundMessage {
                conversation_id: record.conversation_id.clone(),
                text: part_text.clone(),
                user_id: Some(record.user_id.clone()),
                reply_to: Some(record.external_id.clone()),
                part: index + 1,
                parts: parts.len(),
                metadata: metadata.clone(),
            };
            match tokio::time::timeout(send_timeout, adapter.send(outbound)).await {
                Ok(Ok(())) => {
                    ingress.delivery_progress(record.id, (index + 1) as i32).await?;
                }
                Ok(Err(ChannelSendError {
                    message,
                    retryable,
                    retry_after_s,
                })) => {
                    return self
                        .handle_send_failure(&record, &describe_error(&message), retryable, retry_after_s)
                        .await;
                }
                Err(_) => {
                    return self
                        .handle_send_failure(&record, "the send timed out", true, None)
                        .await;
                }
            }
        }

        ingress
            .finish_delivery(record.id, DELIVERY_SENT, None)
            .await?;
        self.tell_of_reply(&record, &adapter, &metadata, &prepared)
            .await;
        Ok(true)
    }

    async fn handle_send_failure(
        &self,
        record: &IngressRow,
        error: &str,
        retryable: bool,
        after_s: Option<f64>,
    ) -> anyhow::Result<bool> {
        let settings = &self.inner.settings;
        let ingress = self.inner.dispatcher.ingress_backend();
        if !retryable || record.delivery_attempts >= settings.max_attempts {
            ingress
                .finish_delivery(record.id, DELIVERY_FAILED, Some(error))
                .await?;
            warn!(
                ingress_id = record.id,
                attempts = record.delivery_attempts,
                error = %error,
                "reply delivery failed permanently"
            );
            return Ok(true);
        }
        let idx = (record.delivery_attempts.max(1) as usize)
            .min(settings.backoff_s.len().max(1))
            - 1;
        let fallback_pause = settings.backoff_s.get(idx).copied().unwrap_or(10.0);
        let pause = after_s.unwrap_or(fallback_pause);
        ingress.retry_delivery(record.id, error, pause).await?;
        Ok(false)
    }

    async fn tell_of_reply(
        &self,
        record: &IngressRow,
        adapter: &Arc<dyn ChannelAdapter>,
        metadata: &BTreeMap<String, String>,
        text: &str,
    ) {
        if !adapter.listens_to(&record.conversation_id, metadata) {
            return;
        }
        let observed = ObservedMessage {
            channel: record.channel.clone(),
            conversation_id: record.conversation_id.clone(),
            sender_id: String::new(),
            message_id: format!("{}#reply", record.external_id),
            text: text.to_string(),
            origin: Origin::Agent,
            is_group: in_group(metadata),
            sender_name: String::new(),
            user_id: record.user_id.clone(),
            answered: true,
            at: Utc::now(),
            metadata: metadata.clone(),
        };
        self.observe(observed).await;
    }

    async fn receive_inbound(
        &self,
        mut inbound: InboundMessage,
        bound: Option<(String, Arc<dyn ChannelAdapter>)>,
    ) -> anyhow::Result<Option<i64>> {
        let channel_name = match &bound {
            Some((name, _)) => name.clone(),
            None => inbound.channel.clone(),
        };
        if inbound.message_id.is_empty()
            || inbound.conversation_id.is_empty()
            || inbound.user_id.is_empty()
        {
            warn!(channel = %channel_name, "channel handed over a message without ids; dropped");
            return Ok(None);
        }
        if inbound.text.trim().is_empty() {
            return Ok(None);
        }

        inbound.channel = channel_name.clone();
        if inbound.text.chars().count() > MAX_INBOUND_CHARS {
            inbound.text = inbound.text.chars().take(MAX_INBOUND_CHARS).collect();
        }

        let (record, created) = self
            .inner
            .dispatcher
            .accept(inbound.clone(), None, true)
            .await?;

        if created && !is_finished(&record) {
            let adapter = match bound {
                Some((_, a)) => Some(a),
                None => {
                    let st = self.inner.state.lock().expect("channel hub state poisoned");
                    st.running.get(&channel_name).cloned()
                }
            };
            if let Some(adapter) = adapter {
                self.show_typing(adapter, &record);
            }
        }

        if created {
            if let Some(ref heard) = self.inner.heard {
                if let Err(err) = heard(inbound).await {
                    warn!(channel = %channel_name, error = %err, "heard listener failed on inbound");
                }
            }
        }

        Ok(Some(record.id))
    }

    fn on_record_finished(&self, record: &IngressRow) {
        let is_running = {
            let mut st = self.inner.state.lock().expect("channel hub state poisoned");
            if let Some(set) = st
                .typing
                .get_mut(&(record.channel.clone(), record.conversation_id.clone()))
            {
                set.remove(&record.id);
            }
            st.running.contains_key(&record.channel)
        };
        if is_running {
            self.schedule_delivery(record.id);
        }
    }

    fn show_typing(&self, adapter: Arc<dyn ChannelAdapter>, record: &IngressRow) {
        let key = (record.channel.clone(), record.conversation_id.clone());
        {
            let mut st = self.inner.state.lock().expect("channel hub state poisoned");
            st.typing.entry(key.clone()).or_default().insert(record.id);
            if st.typing_tasks.contains_key(&key) {
                return;
            }
        }

        let hub = self.clone();
        let metadata = extract_metadata_map(&record.metadata);
        let key_for_task = key.clone();
        let handle = tokio::spawn(async move {
            hub.typing_loop(adapter, key_for_task.clone(), metadata)
                .await;
            let mut st = hub.inner.state.lock().expect("channel hub state poisoned");
            st.typing_tasks.remove(&key_for_task);
        });

        let mut st = self.inner.state.lock().expect("channel hub state poisoned");
        if !handle.is_finished() {
            st.typing_tasks.insert(key, handle);
        }
    }

    async fn typing_loop(
        &self,
        adapter: Arc<dyn ChannelAdapter>,
        key: (String, String),
        metadata: BTreeMap<String, String>,
    ) {
        let every = Duration::from_secs_f64(self.inner.settings.typing_every_s.max(0.2));
        let deadline =
            Instant::now() + Duration::from_secs_f64(self.inner.settings.typing_max_s.max(0.0));

        loop {
            let has_waiting = {
                let st = self.inner.state.lock().expect("channel hub state poisoned");
                st.typing.get(&key).is_some_and(|set| !set.is_empty())
            };
            if !has_waiting || Instant::now() >= deadline {
                break;
            }
            match tokio::time::timeout(every, adapter.typing(&key.1, &metadata)).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    debug!(channel = %key.0, error = %err, "channel could not show typing");
                }
                Err(_) => {
                    debug!(channel = %key.0, "typing indicator timed out");
                }
            }
            tokio::time::sleep(every).await;

            let ids: Vec<i64> = {
                let st = self.inner.state.lock().expect("channel hub state poisoned");
                st.typing
                    .get(&key)
                    .map(|set| set.iter().copied().collect())
                    .unwrap_or_default()
            };
            for id in ids {
                let done = match self.inner.dispatcher.get_record(id).await {
                    Ok(Some(rec)) => is_finished(&rec),
                    Ok(None) => true,
                    Err(_) => false,
                };
                if done {
                    let mut st = self.inner.state.lock().expect("channel hub state poisoned");
                    if let Some(set) = st.typing.get_mut(&key) {
                        set.remove(&id);
                    }
                }
            }
        }

        let mut st = self.inner.state.lock().expect("channel hub state poisoned");
        st.typing.remove(&key);
    }

    fn schedule_delivery(&self, ingress_id: i64) {
        let task_id;
        {
            let mut st = self.inner.state.lock().expect("channel hub state poisoned");
            if !st.inflight.insert(ingress_id) {
                return;
            }
            task_id = self.inner.next_task_id.fetch_add(1, Ordering::Relaxed);
        }

        let hub = self.clone();
        let handle = tokio::spawn(async move {
            hub.deliver_task(ingress_id).await;
            let mut st = hub.inner.state.lock().expect("channel hub state poisoned");
            st.tasks.remove(&task_id);
        });

        let mut st = self.inner.state.lock().expect("channel hub state poisoned");
        if !handle.is_finished() {
            st.tasks.insert(task_id, handle);
        }
    }

    async fn deliver_task(&self, ingress_id: i64) {
        struct InflightGuard {
            inner: Arc<HubInner>,
            ingress_id: i64,
        }
        impl Drop for InflightGuard {
            fn drop(&mut self) {
                let mut st = self.inner.state.lock().expect("channel hub state poisoned");
                st.inflight.remove(&self.ingress_id);
            }
        }

        let settled = {
            let _guard = InflightGuard {
                inner: Arc::clone(&self.inner),
                ingress_id,
            };
            match Arc::clone(&self.inner.slots).acquire_owned().await {
                Ok(_permit) => match self.deliver(ingress_id).await {
                    Ok(s) => s,
                    Err(err) => {
                        warn!(ingress_id, error = %err, "delivery of message failed");
                        false
                    }
                },
                Err(_) => false,
            }
        };

        if settled {
            if let Err(err) = self.schedule_due().await {
                warn!(error = %err, "looking for next due replies failed");
            }
        }
    }

    async fn stop_adapter(&self, name: &str, adapter: Arc<dyn ChannelAdapter>) {
        {
            let mut st = self.inner.state.lock().expect("channel hub state poisoned");
            st.running.remove(name);
        }
        let stop_timeout = Duration::from_secs_f64(self.inner.settings.start_timeout_s.max(1.0));
        match tokio::time::timeout(stop_timeout, adapter.stop()).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                warn!(channel = %name, error = %err, "channel did not stop cleanly");
            }
            Err(_) => {
                warn!(channel = %name, "channel stop timed out");
            }
        }
        info!(channel = %name, "channel stopped");
    }
}

#[async_trait]
impl ChannelHost for ChannelHub {
    async fn register_channel(
        &self,
        plugin: &str,
        adapter: Arc<dyn ChannelAdapter>,
    ) -> anyhow::Result<()> {
        let name = adapter.name().to_string();
        if !valid_channel_name(&name)
            || RESERVED_CHANNELS.contains(&name.as_str())
            || name.starts_with("http-")
        {
            bail!("invalid channel name {name:?}");
        }
        let mut st = self.inner.state.lock().expect("channel hub state poisoned");
        if let Some(existing) = st.registered.get(&name) {
            if existing.plugin != plugin {
                bail!(
                    "channel {name} already belongs to plugin {}",
                    existing.plugin
                );
            }
        }
        st.registered.insert(
            name,
            RegisteredChannel {
                plugin: plugin.to_string(),
                adapter,
            },
        );
        Ok(())
    }

    async fn unregister_channel(&self, plugin: &str, channel_name: &str) -> anyhow::Result<()> {
        let running_to_stop = {
            let mut st = self.inner.state.lock().expect("channel hub state poisoned");
            if let Some(existing) = st.registered.get(channel_name) {
                if existing.plugin != plugin {
                    bail!(
                        "channel {channel_name} belongs to plugin {}, not {plugin}",
                        existing.plugin
                    );
                }
                st.registered.remove(channel_name);
            }
            st.running.get(channel_name).cloned()
        };
        if let Some(adapter) = running_to_stop {
            self.stop_adapter(channel_name, adapter).await;
        }
        Ok(())
    }

    fn channel_plugin(&self, channel: &str) -> Option<String> {
        {
            let st = self.inner.state.lock().expect("channel hub state poisoned");
            if let Some(reg) = st.registered.get(channel) {
                return Some(reg.plugin.clone());
            }
        }
        if let Some(ref provider) = self.inner.channels_provider {
            for (plugin, adapter) in provider() {
                if adapter.name() == channel {
                    return Some(plugin);
                }
            }
        }
        None
    }

    async fn observe(&self, message: ObservedMessage) {
        let mut observers: Vec<Arc<dyn MessageObserver>> = {
            let st = self.inner.state.lock().expect("channel hub state poisoned");
            st.observers.clone()
        };
        if let Some(ref provider) = self.inner.observers_provider {
            observers.extend(provider());
        }
        let timeout = Duration::from_secs_f64(OBSERVER_TIMEOUT_S);
        for observer in observers {
            match tokio::time::timeout(timeout, observer.observe(&message)).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    warn!(
                        channel = %message.channel,
                        error = %err,
                        "message observer failed"
                    );
                }
                Err(_) => {
                    warn!(
                        channel = %message.channel,
                        timeout_s = OBSERVER_TIMEOUT_S,
                        "message observer timed out"
                    );
                }
            }
        }
    }

    async fn send_outbound(&self, channel: &str, message: OutboundMessage) -> anyhow::Result<()> {
        if message.conversation_id.trim().is_empty() {
            bail!("conversation_id cannot be empty");
        }
        let adapter = {
            let st = self.inner.state.lock().expect("channel hub state poisoned");
            st.running.get(channel).cloned()
        };
        let Some(adapter) = adapter else {
            bail!("channel {channel:?} is not running");
        };
        let Some(prepared) = adapter.prepare(&message.text) else {
            bail!("channel {channel:?} refused the outbound text");
        };
        let parts = split_reply(&prepared, adapter.capabilities().max_text_chars);
        if parts.is_empty() {
            bail!("outbound reply is empty after formatting");
        }
        let send_timeout = Duration::from_secs_f64(self.inner.settings.send_timeout_s.max(1.0));
        let total = parts.len();
        for (idx, part_text) in parts.into_iter().enumerate() {
            let part_msg = OutboundMessage {
                conversation_id: message.conversation_id.clone(),
                text: part_text,
                user_id: message.user_id.clone(),
                reply_to: message.reply_to.clone(),
                part: idx + 1,
                parts: total,
                metadata: message.metadata.clone(),
            };
            match tokio::time::timeout(send_timeout, adapter.send(part_msg)).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => bail!("channel {channel} send error: {err}"),
                Err(_) => bail!("channel {channel} send timed out"),
            }
        }
        if adapter.listens_to(&message.conversation_id, &message.metadata) {
            let observed = ObservedMessage {
                channel: channel.to_string(),
                conversation_id: message.conversation_id,
                sender_id: String::new(),
                message_id: format!("approved-{}#reply", Uuid::new_v4()),
                text: prepared,
                origin: Origin::Agent,
                is_group: in_group(&message.metadata),
                sender_name: String::new(),
                user_id: message.user_id.unwrap_or_default(),
                answered: true,
                at: Utc::now(),
                metadata: message.metadata,
            };
            self.observe(observed).await;
        }
        Ok(())
    }
}

#[async_trait]
impl ChannelReceiver for ChannelHub {
    async fn receive(&self, message: InboundMessage) -> anyhow::Result<()> {
        let _ = self.receive_inbound(message, None).await?;
        Ok(())
    }
}

/// Per-channel receiver passed to `ChannelAdapter::start` so each adapter can only submit
/// messages under its own channel name.
struct BoundChannelReceiver {
    hub: ChannelHub,
    channel_name: String,
    adapter: Arc<dyn ChannelAdapter>,
}

#[async_trait]
impl ChannelReceiver for BoundChannelReceiver {
    async fn receive(&self, message: InboundMessage) -> anyhow::Result<()> {
        let _ = self
            .hub
            .receive_inbound(
                message,
                Some((self.channel_name.clone(), Arc::clone(&self.adapter))),
            )
            .await?;
        Ok(())
    }
}
