//! Agent connector client: channel registration loop and persistent outbox (`outbox:<020d>`).
//!
//! All internal calls to `{agent_url}/v1/hooks/connectors/...` bypass the egress proxy via
//! `reqwest::Client::builder().no_proxy()` and sign requests with `sign_connector`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tracing::{debug, error, info, warn};
use url::Url;
use zalo_crypto_store::{sign_connector, Appended, Store, MAX_LIST, OA_SEEN_KEEP_S};
use zalo_domain::{InboundMessage, ObservedMessage};

pub const PROTOCOL: u32 = 1;
pub const OUTBOX: &str = "outbox:";
/// Markers of OA messages already handed over: `oa_seen:<account>:<sha256 of the message id>`.
pub const OA_SEEN: &str = "oa_seen:";
pub const FIRST_RETRY_S: f64 = 2.0;
pub const LAST_RETRY_S: f64 = 60.0;
pub const IDLE_S: f64 = 5.0;
pub const MAX_INBOUND_AGE_S: f64 = 3600.0;
pub const REQUEST_TIMEOUT_S: u64 = 15;
pub const TYPING_TIMEOUT_S: u64 = 5;

fn retry_delay(attempts: u32) -> f64 {
    let exp = attempts.saturating_sub(1).min(30);
    let delay = FIRST_RETRY_S * (1u64 << exp) as f64;
    delay.min(LAST_RETRY_S)
}

fn now_secs_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// How much the outbox may hold while the agent does not take it.
#[derive(Debug, Clone, Copy)]
pub struct OutboxLimits {
    pub max_age_s: u64,
    pub max_rows: u64,
}

fn oa_seen_key(account_id: &str, message_id: &str) -> String {
    format!(
        "{OA_SEEN}{account_id}:{}",
        hex::encode(Sha256::digest(message_id.as_bytes()))
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OutboxEntry {
    kind: String,
    channel: String,
    conversation_id: String,
    path: String,
    body: Value,
    #[serde(default)]
    attempts: u32,
    #[serde(default)]
    next_at: f64,
    #[serde(default)]
    queued_at: Option<f64>,
}

struct AgentClientState {
    seq: u128,
    wanted: HashMap<String, Option<Value>>,
    applied: HashMap<String, Value>,
    register_failures: u32,
    register_at: f64,
    sleep_s: f64,
}

impl Default for AgentClientState {
    fn default() -> Self {
        Self {
            seq: 0,
            wanted: HashMap::new(),
            applied: HashMap::new(),
            register_failures: 0,
            register_at: 0.0,
            sleep_s: IDLE_S,
        }
    }
}

struct AgentClientInner {
    store: Store,
    base: String,
    callback_url: String,
    connector: String,
    key: String,
    limits: OutboxLimits,
    /// Rows dropped by the row cap since the last summary line.
    dropped_over_cap: AtomicUsize,
    http: reqwest::Client,
    wake: Notify,
    state: Mutex<AgentClientState>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

#[derive(Clone)]
pub struct AgentClient {
    inner: Arc<AgentClientInner>,
}

impl AgentClient {
    pub fn new(
        store: Store,
        agent_url: &str,
        callback_url: &str,
        connector: &str,
        key: &str,
        limits: OutboxLimits,
    ) -> Self {
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(REQUEST_TIMEOUT_S))
            .build()
            .expect("failed to build internal agent reqwest client");
        Self {
            inner: Arc::new(AgentClientInner {
                store,
                base: format!("{}/v1/hooks/connectors", agent_url.trim_end_matches('/')),
                callback_url: callback_url.to_string(),
                connector: connector.to_string(),
                key: key.to_string(),
                limits,
                dropped_over_cap: AtomicUsize::new(0),
                http,
                wake: Notify::new(),
                state: Mutex::new(AgentClientState::default()),
                tasks: Mutex::new(Vec::new()),
            }),
        }
    }

    // --- registration ---

    pub fn set_channel(
        &self,
        name: &str,
        rules: &str,
        disabled_tools: &[String],
        markdown: bool,
        require_role: bool,
    ) {
        let mut sorted_tools = disabled_tools.to_vec();
        sorted_tools.sort();
        let body = json!({
            "protocol": PROTOCOL,
            "callback_url": self.inner.callback_url,
            "max_text_chars": Value::Null,
            "markdown": markdown,
            "rules": rules,
            "disabled_tools": sorted_tools,
            "require_role": require_role,
        });
        let changed = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.wanted.get(name) != Some(&Some(body.clone())) {
                state.wanted.insert(name.to_string(), Some(body));
                true
            } else {
                false
            }
        };
        if changed {
            self.inner.wake.notify_one();
        }
    }

    pub fn remove_channel(&self, name: &str) {
        let changed = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.wanted.contains_key(name) || state.applied.contains_key(name) {
                state.wanted.insert(name.to_string(), None);
                true
            } else {
                false
            }
        };
        if changed {
            self.inner.wake.notify_one();
        }
    }

    pub async fn forget_channel(&self, name: &str) {
        self.remove_channel(name);
        if let Ok(rows) = self.inner.store.list(OUTBOX, MAX_LIST).await {
            for (key, entry) in rows {
                if entry.get("channel").and_then(Value::as_str) == Some(name) {
                    let _ = self.inner.store.delete(&key).await;
                }
            }
        }
    }

    async fn register_all(&self) {
        let now = now_secs_f64();
        let snapshot: Vec<(String, Option<Value>)> = {
            let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if now < state.register_at {
                return;
            }
            state
                .wanted
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        };

        let mut failed = false;
        for (name, body) in snapshot {
            let skip = {
                let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                match &body {
                    Some(wanted_body) => state.applied.get(&name) == Some(wanted_body),
                    None => {
                        if !state.applied.contains_key(&name) {
                            if matches!(state.wanted.get(&name), Some(None)) {
                                state.wanted.remove(&name);
                            }
                            true
                        } else {
                            false
                        }
                    }
                }
            };
            if skip {
                continue;
            }

            let method = if body.is_none() { "DELETE" } else { "PUT" };
            let encoded = match &body {
                None => Vec::new(),
                Some(b) => match serde_json::to_vec(b) {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        warn!("failed to encode registration body for {}: {}", name, err);
                        failed = true;
                        continue;
                    }
                },
            };

            let response = match self
                .request(
                    method,
                    &format!("/channels/{name}"),
                    &encoded,
                    Duration::from_secs(REQUEST_TIMEOUT_S),
                )
                .await
            {
                Ok(resp) => resp,
                Err(err) => {
                    warn!(
                        "channel {} not registered, the agent is unreachable ({})",
                        name, err
                    );
                    failed = true;
                    continue;
                }
            };

            let status = response.status();
            if status == StatusCode::OK || (body.is_none() && status == StatusCode::NOT_FOUND) {
                let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                match body {
                    None => {
                        state.applied.remove(&name);
                        if matches!(state.wanted.get(&name), Some(None)) {
                            state.wanted.remove(&name);
                        }
                    }
                    Some(b) => {
                        state.applied.insert(name.clone(), b);
                        info!("channel {} registered with the agent", name);
                    }
                }
                continue;
            }

            Self::log_refusal(&format!("registering channel {name}"), status);
            failed = true;
        }

        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if failed {
            state.register_failures = state.register_failures.saturating_add(1);
            state.register_at = now_secs_f64() + retry_delay(state.register_failures);
        } else {
            state.register_failures = 0;
        }
    }

    // --- what the channels hand over ---

    pub async fn inbound(&self, message: InboundMessage) {
        if let Some(row) = self.inbound_row(message) {
            self.enqueue(row).await;
        }
    }

    pub async fn observed(&self, message: ObservedMessage) {
        if let Some(row) = self.observed_row(message) {
            self.enqueue(row).await;
        }
    }

    /// Whether an OA message was already handed over.
    pub async fn oa_seen(&self, account_id: &str, message_id: &str) -> Result<bool, String> {
        self.inner
            .store
            .get(&oa_seen_key(account_id, message_id))
            .await
            .map(|found| found.is_some())
    }

    /// Hands over one OA message: its "seen" marker and its outbox rows are committed together, so
    /// a failure leaves it unseen for Zalo's next try and a second copy queues nothing.
    /// `Ok(false)` means it had been handed over before.
    pub async fn accept_oa(
        &self,
        account_id: &str,
        message_id: &str,
        observed: Option<ObservedMessage>,
        inbound: Option<InboundMessage>,
    ) -> Result<bool, String> {
        let rows: Vec<(String, Value)> = observed
            .and_then(|message| self.observed_row(message))
            .into_iter()
            .chain(inbound.and_then(|message| self.inbound_row(message)))
            .collect();
        let queued = !rows.is_empty();
        let marker = (
            oa_seen_key(account_id, message_id),
            json!({ "at": now_secs_f64() }),
        );
        match self.append(Some(marker), rows).await? {
            Appended::Duplicate => Ok(false),
            Appended::Stored { .. } => {
                if queued {
                    self.inner.wake.notify_one();
                }
                Ok(true)
            }
        }
    }

    fn inbound_row(&self, message: InboundMessage) -> Option<(String, Value)> {
        if message.message_id.is_empty()
            || message.conversation_id.is_empty()
            || message.user_id.is_empty()
        {
            warn!(
                "channel {} handed over a message without ids; dropped",
                message.channel
            );
            return None;
        }
        if message.text.trim().is_empty() {
            return None;
        }
        let body = json!({
            "conversation_id": message.conversation_id,
            "user_id": message.user_id,
            "message_id": message.message_id,
            "text": message.text,
            "metadata": message.metadata,
        });
        self.row(&message.channel, &message.conversation_id, "inbound", body)
    }

    fn observed_row(&self, message: ObservedMessage) -> Option<(String, Value)> {
        let body = json!({
            "conversation_id": message.conversation_id,
            "sender_id": message.sender_id,
            "message_id": message.message_id,
            "text": message.text,
            "origin": message.origin,
            "is_group": message.is_group,
            "sender_name": message.sender_name,
            "user_id": message.user_id,
            "answered": message.answered,
            "at": message.at.to_rfc3339(),
            "metadata": message.metadata,
        });
        self.row(&message.channel, &message.conversation_id, "observed", body)
    }

    pub fn typing(&self, channel: &str, conversation_id: &str) {
        if self.inner.key.is_empty() {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let client = self.clone();
        let channel = channel.to_string();
        let conversation_id = conversation_id.to_string();
        let task = handle.spawn(async move {
            let body = serde_json::to_vec(&json!({ "conversation_id": conversation_id }))
                .unwrap_or_default();
            if let Err(err) = client
                .request(
                    "POST",
                    &format!("/channels/{channel}/typing"),
                    &body,
                    Duration::from_secs(TYPING_TIMEOUT_S),
                )
                .await
            {
                debug!("typing of {} not told ({})", channel, err);
            }
        });
        let mut tasks = self.inner.tasks.lock().unwrap_or_else(|e| e.into_inner());
        tasks.retain(|t| !t.is_finished());
        tasks.push(task);
    }

    /// One outbox row, or `None` without a connector key: no agent will ever collect it.
    fn row(
        &self,
        channel: &str,
        conversation_id: &str,
        kind: &str,
        body: Value,
    ) -> Option<(String, Value)> {
        if self.inner.key.is_empty() {
            return None;
        }
        let seq = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let next = state.seq.saturating_add(1).max(now_nanos());
            state.seq = next;
            next
        };
        let entry = OutboxEntry {
            kind: kind.to_string(),
            channel: channel.to_string(),
            conversation_id: conversation_id.to_string(),
            path: format!("/channels/{channel}/{kind}"),
            body,
            attempts: 0,
            next_at: 0.0,
            queued_at: Some(now_secs_f64()),
        };
        match serde_json::to_value(&entry) {
            Ok(encoded) => Some((format!("{OUTBOX}{seq:020}"), encoded)),
            Err(err) => {
                error!("failed to encode {} of {}: {}", kind, channel, err);
                None
            }
        }
    }

    async fn enqueue(&self, row: (String, Value)) {
        match self.append(None, vec![row]).await {
            Ok(_) => self.inner.wake.notify_one(),
            Err(err) => error!("failed to enqueue a message for the agent: {}", err),
        }
    }

    async fn append(
        &self,
        marker: Option<(String, Value)>,
        rows: Vec<(String, Value)>,
    ) -> Result<Appended, String> {
        let done = self
            .inner
            .store
            .append_once(marker, rows, OUTBOX, self.inner.limits.max_rows)
            .await?;
        if let Appended::Stored { dropped } = done {
            self.inner
                .dropped_over_cap
                .fetch_add(dropped, Ordering::Relaxed);
        }
        Ok(done)
    }

    /// Periodic cleanup: drops outbox rows past the age limit (also those left from a time when a
    /// connector key was set) and expired "seen" markers, with one summary line for the outbox.
    pub async fn prune(&self) {
        let max_age_ns = u128::from(self.inner.limits.max_age_s) * 1_000_000_000;
        let cutoff = now_nanos().saturating_sub(max_age_ns);
        let too_old = match self
            .inner
            .store
            .delete_range(OUTBOX, &format!("{OUTBOX}{cutoff:020}"))
            .await
        {
            Ok(count) => count,
            Err(err) => {
                warn!("the outbox was not trimmed ({})", err);
                0
            }
        };
        self.log_dropped(too_old);

        let before = now_secs_f64() - OA_SEEN_KEEP_S as f64;
        if let Err(err) = self.inner.store.delete_older(OA_SEEN, before).await {
            warn!("old OA message markers were not deleted ({})", err);
        }
    }

    fn log_dropped(&self, too_old: usize) {
        let over_cap = self.inner.dropped_over_cap.swap(0, Ordering::Relaxed);
        if too_old + over_cap > 0 {
            warn!(
                "outbox trimmed, oldest first: {} rows older than {} days, {} rows over the limit of {}",
                too_old,
                self.inner.limits.max_age_s / 86_400,
                over_cap,
                self.inner.limits.max_rows
            );
        }
    }

    pub async fn pending(&self) -> usize {
        self.inner
            .store
            .list(OUTBOX, MAX_LIST)
            .await
            .map(|rows| rows.len())
            .unwrap_or(0)
    }

    // --- the pusher ---

    pub async fn run(&self) {
        loop {
            self.step().await;
            self.sleep().await;
        }
    }

    pub async fn step(&self) {
        if self.inner.key.is_empty() {
            return;
        }
        self.register_all().await;

        let rows = match self.inner.store.list(OUTBOX, MAX_LIST).await {
            Ok(rows) => rows,
            Err(err) => {
                error!("the outbox round failed reading store ({})", err);
                return;
            }
        };

        let mut blocked: HashSet<(String, String)> = HashSet::new();
        let mut soonest = IDLE_S + now_secs_f64();

        for (key, raw) in rows {
            let mut entry: OutboxEntry = match serde_json::from_value(raw) {
                Ok(entry) => entry,
                Err(err) => {
                    warn!("corrupt outbox entry {} dropped ({})", key, err);
                    let _ = self.inner.store.delete(&key).await;
                    continue;
                }
            };
            let conversation = (entry.channel.clone(), entry.conversation_id.clone());
            if blocked.contains(&conversation) {
                continue;
            }

            let now = now_secs_f64();
            if entry.kind == "inbound" && now - entry.queued_at.unwrap_or(now) > MAX_INBOUND_AGE_S {
                warn!(
                    "inbound of {} older than {:.0} s dropped",
                    entry.channel, MAX_INBOUND_AGE_S
                );
                let _ = self.inner.store.delete(&key).await;
                continue;
            }

            if entry.next_at > now || !self.push(&key, &mut entry).await {
                blocked.insert(conversation);
                soonest = soonest.min(entry.next_at);
            }
        }

        let sleep_s = (soonest - now_secs_f64()).max(0.05);
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.sleep_s = sleep_s;
    }

    async fn push(&self, key: &str, entry: &mut OutboxEntry) -> bool {
        let body = match serde_json::to_vec(&entry.body) {
            Ok(bytes) => bytes,
            Err(err) => {
                return self
                    .failed(key, entry, &format!("encode error ({err})"), true)
                    .await;
            }
        };

        let response = match self
            .request(
                "POST",
                &entry.path,
                &body,
                Duration::from_secs(REQUEST_TIMEOUT_S),
            )
            .await
        {
            Ok(resp) => {
                if resp.status() == StatusCode::NOT_FOUND {
                    let should_reregister = {
                        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                        if matches!(state.wanted.get(&entry.channel), Some(Some(_))) {
                            state.applied.remove(&entry.channel);
                            state.register_at = 0.0;
                            true
                        } else {
                            false
                        }
                    };
                    if should_reregister {
                        self.register_all().await;
                        match self
                            .request(
                                "POST",
                                &entry.path,
                                &body,
                                Duration::from_secs(REQUEST_TIMEOUT_S),
                            )
                            .await
                        {
                            Ok(retry_resp) => retry_resp,
                            Err(err) => {
                                return self
                                    .failed(
                                        key,
                                        entry,
                                        &format!("the agent is unreachable ({err})"),
                                        false,
                                    )
                                    .await;
                            }
                        }
                    } else {
                        resp
                    }
                } else {
                    resp
                }
            }
            Err(err) => {
                return self
                    .failed(
                        key,
                        entry,
                        &format!("the agent is unreachable ({err})"),
                        false,
                    )
                    .await;
            }
        };

        let status = response.status();
        if status == StatusCode::OK {
            let _ = self.inner.store.delete(key).await;
            return true;
        }
        Self::log_refusal(
            &format!("pushing {} of {}", entry.kind, entry.channel),
            status,
        );
        self.failed(key, entry, &format!("HTTP {}", status.as_u16()), true)
            .await
    }

    async fn failed(&self, key: &str, entry: &mut OutboxEntry, why: &str, warn_always: bool) -> bool {
        entry.attempts = entry.attempts.saturating_add(1);
        let pause = retry_delay(entry.attempts);
        entry.next_at = now_secs_f64() + pause;
        if let Ok(encoded) = serde_json::to_value(&*entry) {
            // Not an upsert: a row trimmed while it was being pushed stays gone.
            let _ = self.inner.store.replace_existing(key, &encoded).await;
        }
        if warn_always || entry.attempts == 1 || entry.attempts == 5 || entry.attempts % 30 == 0 {
            warn!(
                "{} of {} kept, {}; attempt {}, trying again in {:.0} s",
                entry.kind, entry.channel, why, entry.attempts, pause
            );
        }
        false
    }

    fn log_refusal(what: &str, status: StatusCode) {
        if status == StatusCode::UNAUTHORIZED {
            error!(
                "THE AGENT REFUSES THE CONNECTOR KEY while {} (401): CONNECTOR_KEY is wrong or was revoked; nothing is lost, messages wait in the outbox",
                what
            );
        }
    }

    async fn sleep(&self) {
        let sleep_s = {
            let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.sleep_s
        };
        let _ = tokio::time::timeout(
            Duration::from_secs_f64(sleep_s.max(0.05)),
            self.inner.wake.notified(),
        )
        .await;
    }

    async fn request(
        &self,
        method: &str,
        suffix: &str,
        body: &[u8],
        timeout: Duration,
    ) -> Result<reqwest::Response, String> {
        let full_url = format!("{}{}", self.inner.base, suffix);
        let parsed = Url::parse(&full_url)
            .map_err(|err| format!("invalid agent url '{full_url}': {err}"))?;
        let http_method = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|err| format!("invalid HTTP method '{method}': {err}"))?;
        let headers = sign_connector(
            &self.inner.key,
            &self.inner.connector,
            method,
            parsed.path(),
            body,
            now_unix_secs(),
        );
        let mut req = self.inner.http.request(http_method, &full_url).timeout(timeout);
        for (name, value) in headers {
            req = req.header(name, value);
        }
        if !body.is_empty() {
            req = req
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body.to_vec());
        }
        req.send().await.map_err(|err| err.to_string())
    }

    pub fn close(&self) {
        self.log_dropped(0);
        let mut tasks = self.inner.tasks.lock().unwrap_or_else(|e| e.into_inner());
        for handle in tasks.drain(..) {
            handle.abort();
        }
    }
}
