//! Agent-to-connector callback routes (`GET /health`, `POST /send`, `POST /typing`,
//! `POST /groups`, `POST /group-messages`, `POST /send-attachment`, `POST /actions/catalog`,
//! `POST /actions/execute`, `POST /events`) and background reply sender queue.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::sync::Notify;
use tracing::{debug, error, warn};
use zalo_bridge_api::ZaloBridgeError;
use zalo_channels::Channel;
use zalo_crypto_store::{verify_connector, Config, Store, MAX_LIST};
use zalo_domain::{split_reply, OutboundMessage, PROACTIVE, THREAD_GROUP};

use crate::service::ZaloService;

pub const DELIVERY: &str = "delivery:";
pub const JOB: &str = "sendjob:";
pub const KEEP_DELIVERY_S: f64 = 24.0 * 3600.0;
pub const RETRY_S: &[f64] = &[2.0, 10.0, 60.0, 300.0];
pub const MAX_ATTEMPTS: u32 = 8;
pub const NOT_RUNNING_RETRY_S: f64 = 30.0;
pub const IDLE_S: f64 = 5.0;

fn default_true() -> bool {
    true
}

fn default_history_limit() -> usize {
    50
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

#[derive(Debug, Clone, Deserialize)]
pub struct SendBody {
    pub delivery_id: String,
    pub channel: String,
    pub conversation_id: String,
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub reply_to: Option<String>,
    pub text: String,
    #[serde(default)]
    pub metadata: HashMap<String, String>,
}

impl SendBody {
    fn validate(&self) -> bool {
        (1..=200).contains(&self.delivery_id.chars().count())
            && (1..=64).contains(&self.channel.chars().count())
            && (1..=200).contains(&self.conversation_id.chars().count())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct TypingBody {
    pub channel: String,
    pub conversation_id: String,
    #[serde(default)]
    pub metadata: HashMap<String, String>,
}

impl TypingBody {
    fn validate(&self) -> bool {
        (1..=64).contains(&self.channel.chars().count())
            && (1..=200).contains(&self.conversation_id.chars().count())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct GroupsBody {
    #[serde(default = "default_true")]
    pub refresh: bool,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default = "default_true")]
    pub include_disabled: bool,
}

impl GroupsBody {
    fn validate(&self) -> bool {
        self.account_id
            .as_ref()
            .is_none_or(|id| id.chars().count() <= 64)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct GroupMessagesBody {
    pub thread_id: String,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default = "default_history_limit")]
    pub limit: usize,
}

impl GroupMessagesBody {
    fn validate(&self) -> bool {
        let tid_len = self.thread_id.trim().chars().count();
        (1..=200).contains(&tid_len)
            && self
                .account_id
                .as_ref()
                .is_none_or(|id| id.chars().count() <= 64)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct OutboundAttachment {
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub data_base64: Option<String>,
    #[serde(default)]
    pub file_path: Option<String>,
    #[serde(default)]
    pub mime_type: Option<String>,
}

impl OutboundAttachment {
    fn validate(&self) -> bool {
        let filename_len = self.filename.chars().count();
        if let Some(fp) = self
            .file_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return fp.chars().count() <= 1024 && filename_len <= 255;
        }
        let has_base64 = self
            .data_base64
            .as_deref()
            .is_some_and(|b64| !b64.trim().is_empty());
        has_base64 && (1..=255).contains(&filename_len)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SendAttachmentBody {
    pub delivery_id: String,
    pub channel: String,
    pub conversation_id: String,
    #[serde(default)]
    pub text: String,
    pub attachments: Vec<OutboundAttachment>,
    #[serde(default)]
    pub metadata: HashMap<String, String>,
}

impl SendAttachmentBody {
    fn validate(&self) -> bool {
        (1..=200).contains(&self.delivery_id.chars().count())
            && (1..=64).contains(&self.channel.chars().count())
            && (1..=200).contains(&self.conversation_id.chars().count())
            && (1..=5).contains(&self.attachments.len())
            && self.attachments.iter().all(OutboundAttachment::validate)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ExecuteActionBody {
    #[serde(default)]
    pub account_id: Option<String>,
    pub action: String,
    #[serde(default)]
    pub args: Vec<Value>,
    #[serde(default = "default_true")]
    pub proactive: bool,
}

impl ExecuteActionBody {
    fn validate(&self) -> bool {
        let action = self.action.trim();
        !action.is_empty()
            && action.chars().count() <= 80
            && self.args.len() <= 20
            && self
                .account_id
                .as_ref()
                .is_none_or(|id| id.chars().count() <= 64)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct EventsQueryBody {
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default = "default_history_limit")]
    pub limit: usize,
}

impl EventsQueryBody {
    fn validate(&self) -> bool {
        self.account_id
            .as_ref()
            .is_none_or(|id| id.chars().count() <= 64)
            && self.kind.as_ref().is_none_or(|k| k.chars().count() <= 64)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SendJob {
    delivery_id: String,
    channel: String,
    conversation_id: String,
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    reply_to: Option<String>,
    #[serde(default)]
    metadata: HashMap<String, String>,
    parts: Vec<String>,
    #[serde(default)]
    sent: usize,
    #[serde(default)]
    attempts: u32,
    #[serde(default)]
    next_at: f64,
}

pub fn failure(
    status_code: StatusCode,
    message: &str,
    retryable: bool,
    retry_after_s: Option<f64>,
) -> Response {
    (
        status_code,
        Json(json!({
            "error": message,
            "retryable": retryable,
            "retry_after_s": retry_after_s,
        })),
    )
        .into_response()
}

fn bridge_error_response(err: &ZaloBridgeError) -> Response {
    let (status, retryable) = match err.kind.as_str() {
        "not_running" | "transport" | "rate_limited" | "bridge_disabled" => {
            (StatusCode::SERVICE_UNAVAILABLE, true)
        }
        "kill_switch" | "blocked" => (StatusCode::CONFLICT, false),
        "zalo_rejected" => (StatusCode::BAD_GATEWAY, false),
        _ => (StatusCode::UNPROCESSABLE_ENTITY, false),
    };
    let message = if err.message.is_empty() {
        err.kind.as_str()
    } else {
        err.message.as_str()
    };
    failure(status, message, retryable, None)
}

struct SenderInner {
    config: Config,
    service: ZaloService,
    store: Store,
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    seq: Mutex<u128>,
    wake: Notify,
    sleep_s: Mutex<f64>,
}

struct DeliveryLockGuard {
    sender: Arc<SenderInner>,
    delivery_id: String,
    lock: Arc<tokio::sync::Mutex<()>>,
}

impl Drop for DeliveryLockGuard {
    fn drop(&mut self) {
        let mut guard = self.sender.locks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(&self.delivery_id) {
            if Arc::ptr_eq(existing, &self.lock) && Arc::strong_count(existing) == 2 {
                guard.remove(&self.delivery_id);
            }
        }
    }
}

#[derive(Clone)]
pub struct Sender {
    inner: Arc<SenderInner>,
}

impl Sender {
    pub fn new(config: Config, service: ZaloService, store: Store) -> Self {
        Self {
            inner: Arc::new(SenderInner {
                config,
                service,
                store,
                locks: Mutex::new(HashMap::new()),
                seq: Mutex::new(0),
                wake: Notify::new(),
                sleep_s: Mutex::new(IDLE_S),
            }),
        }
    }

    fn delivery_lock(&self, delivery_id: &str) -> DeliveryLockGuard {
        let lock = {
            let mut guard = self.inner.locks.lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(
                guard
                    .entry(delivery_id.to_string())
                    .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
            )
        };
        DeliveryLockGuard {
            sender: Arc::clone(&self.inner),
            delivery_id: delivery_id.to_string(),
            lock,
        }
    }

    pub async fn send(&self, body: SendBody) -> Response {
        let (exists, channel) = self.inner.service.channel_state(&body.channel);
        if !exists {
            return failure(StatusCode::UNPROCESSABLE_ENTITY, "no such account", false, None);
        }
        let Some(channel) = channel else {
            return failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "the channel is not running",
                true,
                None,
            );
        };

        let lock_guard = self.delivery_lock(&body.delivery_id);
        let response = {
            let _guard = lock_guard.lock.lock().await;
            let delivery_key = format!("{DELIVERY}{}", body.delivery_id);
            match self.inner.store.get(&delivery_key).await {
                Ok(Some(record)) => {
                    let parts = record.get("parts").cloned().unwrap_or(json!(0));
                    return (StatusCode::OK, Json(json!({ "sent": parts }))).into_response();
                }
                Ok(None) => {}
                Err(err) => {
                    warn!("failed to read delivery record: {}", err);
                    return failure(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "store unavailable",
                        true,
                        None,
                    );
                }
            }

            let Some(prepared) = channel.prepare(&body.text) else {
                return failure(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "the channel refused the reply",
                    false,
                    None,
                );
            };
            let parts = split_reply(&prepared, channel.capabilities().max_text_chars);
            let parts_len = parts.len();

            let seq = {
                let mut seq_guard = self.inner.seq.lock().unwrap_or_else(|e| e.into_inner());
                let next = seq_guard.saturating_add(1).max(now_nanos());
                *seq_guard = next;
                next
            };

            let job = SendJob {
                delivery_id: body.delivery_id.clone(),
                channel: body.channel,
                conversation_id: body.conversation_id,
                user_id: body.user_id,
                reply_to: body.reply_to,
                metadata: body.metadata,
                parts,
                sent: 0,
                attempts: 0,
                next_at: 0.0,
            };

            let mut accepted = vec![(
                delivery_key,
                json!({
                    "at": now_secs_f64(),
                    "parts": parts_len,
                }),
            )];
            if parts_len > 0 {
                match serde_json::to_value(&job) {
                    Ok(encoded) => accepted.push((format!("{JOB}{seq:020}"), encoded)),
                    Err(err) => {
                        error!("failed to encode send job: {}", err);
                        return failure(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "failed to queue reply",
                            true,
                            None,
                        );
                    }
                }
            }

            if let Err(err) = self.inner.store.put_many(accepted).await {
                error!("failed to store send job: {}", err);
                return failure(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "store unavailable",
                    true,
                    None,
                );
            }

            (StatusCode::OK, Json(json!({ "sent": parts_len }))).into_response()
        };

        drop(lock_guard);
        self.inner.wake.notify_one();
        response
    }

    pub async fn run(&self) {
        loop {
            self.step().await;
            let sleep_s = {
                let guard = self.inner.sleep_s.lock().unwrap_or_else(|e| e.into_inner());
                guard.max(0.05)
            };
            let _ = tokio::time::timeout(
                Duration::from_secs_f64(sleep_s),
                self.inner.wake.notified(),
            )
            .await;
        }
    }

    pub async fn step(&self) {
        let now = now_secs_f64();
        let mut soonest = now + IDLE_S;
        let mut busy: HashSet<(String, String)> = HashSet::new();

        let rows = match self.inner.store.list(JOB, MAX_LIST).await {
            Ok(rows) => rows,
            Err(err) => {
                error!("the send round failed ({})", err);
                return;
            }
        };

        for (key, raw) in rows {
            let mut job: SendJob = match serde_json::from_value(raw) {
                Ok(job) => job,
                Err(err) => {
                    warn!("corrupt send job {} dropped ({})", key, err);
                    let _ = self.inner.store.delete(&key).await;
                    continue;
                }
            };
            let conversation = (job.channel.clone(), job.conversation_id.clone());
            if busy.contains(&conversation) {
                continue;
            }
            busy.insert(conversation);
            if job.next_at <= now {
                self.send_part(&key, &mut job).await;
            }
            if job.next_at > now {
                soonest = soonest.min(job.next_at);
            }
        }

        let next_sleep = (soonest - now_secs_f64()).max(0.05);
        let mut guard = self.inner.sleep_s.lock().unwrap_or_else(|e| e.into_inner());
        *guard = next_sleep;
    }

    async fn send_part(&self, key: &str, job: &mut SendJob) {
        let (exists, channel) = self.inner.service.channel_state(&job.channel);
        if !exists {
            warn!(
                "reply {} dropped: the account {} is gone",
                job.delivery_id, job.channel
            );
            let _ = self.inner.store.delete(key).await;
            return;
        }
        let Some(channel) = channel else {
            job.next_at = now_secs_f64() + NOT_RUNNING_RETRY_S;
            if let Ok(encoded) = serde_json::to_value(&*job) {
                let _ = self.inner.store.put(key, &encoded).await;
            }
            return;
        };

        let index = job.sent;
        if index >= job.parts.len() {
            let _ = self.inner.store.delete(key).await;
            self.inner.wake.notify_one();
            return;
        }

        let message = OutboundMessage {
            conversation_id: job.conversation_id.clone(),
            text: job.parts[index].clone(),
            user_id: job.user_id.clone(),
            reply_to: job.reply_to.clone(),
            part: index + 1,
            parts: job.parts.len(),
            metadata: job.metadata.clone(),
        };

        match channel.send(&message).await {
            Ok(()) => {
                job.sent = index + 1;
                job.attempts = 0;
                if job.sent >= job.parts.len() {
                    let _ = self.inner.store.delete(key).await;
                    self.inner.wake.notify_one();
                    return;
                }
                let (low, high) = self.inner.config.part_pause_s;
                let pause = if high > low {
                    rand::thread_rng().gen_range(low..=high)
                } else {
                    low
                };
                job.next_at = now_secs_f64() + pause;
                if let Ok(encoded) = serde_json::to_value(&*job) {
                    let _ = self.inner.store.put(key, &encoded).await;
                }
            }
            Err(err) => {
                if !err.retryable {
                    warn!(
                        "reply {} part {} refused for good: {}",
                        job.delivery_id,
                        index + 1,
                        err.message
                    );
                    let _ = self.inner.store.delete(key).await;
                    return;
                }
                self.retry(key, job, &err.message, err.retry_after_s).await;
            }
        }
    }

    async fn retry(&self, key: &str, job: &mut SendJob, why: &str, after_s: Option<f64>) {
        job.attempts = job.attempts.saturating_add(1);
        if job.attempts >= MAX_ATTEMPTS {
            error!(
                "reply {} given up at part {} after {} tries: {}",
                job.delivery_id,
                job.sent + 1,
                job.attempts,
                why
            );
            let _ = self.inner.store.delete(key).await;
            return;
        }
        let pause = after_s.unwrap_or_else(|| {
            let idx = (job.attempts as usize).min(RETRY_S.len()) - 1;
            RETRY_S[idx]
        });
        warn!(
            "reply {} part {} not sent ({}); again in {:.0} s",
            job.delivery_id,
            job.sent + 1,
            why,
            pause
        );
        job.next_at = now_secs_f64() + pause;
        if let Ok(encoded) = serde_json::to_value(&*job) {
            let _ = self.inner.store.put(key, &encoded).await;
        }
    }

    pub async fn typing(&self, body: TypingBody) {
        let (_, Some(channel)) = self.inner.service.channel_state(&body.channel) else {
            return;
        };
        if let Err(err) = channel.typing(&body.conversation_id, &body.metadata).await {
            debug!("typing on {} failed ({})", body.channel, err);
        }
    }

    pub async fn groups(&self, body: GroupsBody) -> Response {
        if body.refresh {
            if let Err(err) = self.inner.service.sync_groups(body.account_id.as_deref()).await {
                debug!("groups sync skipped ({:?})", err);
            }
        }
        let items = self
            .inner
            .service
            .groups()
            .list(body.account_id.as_deref(), !body.include_disabled)
            .await
            .unwrap_or_default();
        let out: Vec<Value> = items
            .into_iter()
            .map(|g| {
                let (label, is_running) = self.inner.service.account_meta(&g.account_id);
                json!({
                    "channel": format!("zalo-{}", g.account_id),
                    "account_id": g.account_id,
                    "account_label": label,
                    "running": is_running,
                    "thread_id": g.thread_id,
                    "name": g.name,
                    "description": g.description,
                    "report_enabled": g.report_enabled,
                })
            })
            .collect();
        (StatusCode::OK, Json(json!({ "groups": out }))).into_response()
    }

    pub async fn group_messages(&self, body: GroupMessagesBody) -> Response {
        let thread_id = body.thread_id.trim();
        let account_id = body
            .account_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let limit = body.limit.clamp(1, 200);
        match self
            .inner
            .service
            .group_messages(account_id, thread_id, limit)
            .await
        {
            Ok(payload) => (StatusCode::OK, Json(payload)).into_response(),
            Err(err) => {
                let status = if err.contains("not found") {
                    StatusCode::NOT_FOUND
                } else {
                    StatusCode::UNPROCESSABLE_ENTITY
                };
                failure(status, &err, false, None)
            }
        }
    }

    pub async fn send_attachment(&self, body: SendAttachmentBody) -> Response {
        let (exists, channel) = self.inner.service.channel_state(&body.channel);
        if !exists {
            return failure(StatusCode::UNPROCESSABLE_ENTITY, "no such account", false, None);
        }
        let Some(channel) = channel else {
            return failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "the channel is not running",
                true,
                None,
            );
        };
        if matches!(channel, Channel::Bot(_)) {
            return failure(
                StatusCode::UNPROCESSABLE_ENTITY,
                "bot channels cannot send attachments",
                false,
                None,
            );
        }

        let lock_guard = self.delivery_lock(&body.delivery_id);
        let response = {
            let _guard = lock_guard.lock.lock().await;
            let delivery_key = format!("{DELIVERY}{}", body.delivery_id);
            match self.inner.store.get(&delivery_key).await {
                Ok(Some(record)) => {
                    let msg_id = record
                        .as_object()
                        .and_then(|obj| obj.get("msg_id"))
                        .cloned()
                        .unwrap_or(Value::Null);
                    let attachments = record
                        .as_object()
                        .and_then(|obj| obj.get("attachments"))
                        .and_then(Value::as_u64)
                        .unwrap_or(body.attachments.len() as u64);
                    return (
                        StatusCode::OK,
                        Json(json!({
                            "ok": true,
                            "sent": 1,
                            "msg_id": msg_id,
                            "attachments": attachments,
                        })),
                    )
                        .into_response();
                }
                Ok(None) => {}
                Err(err) => {
                    warn!("failed to read attachment delivery record: {}", err);
                    return failure(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "store unavailable",
                        true,
                        None,
                    );
                }
            }

            let mut payload_attachments = Vec::with_capacity(body.attachments.len());
            for item in &body.attachments {
                if let Some(fp) = item.file_path.as_deref().filter(|s| !s.trim().is_empty()) {
                    let resolved = match zalo_domain::resolve_shared_media_path(
                        &self.inner.config.shared_media_dir,
                        fp.trim(),
                        (!item.filename.trim().is_empty()).then_some(item.filename.trim()),
                        item.mime_type.as_deref(),
                    ) {
                        Ok(resolved) => resolved,
                        Err(err) => {
                            return failure(
                                StatusCode::UNPROCESSABLE_ENTITY,
                                &err.to_string(),
                                false,
                                None,
                            );
                        }
                    };
                    payload_attachments.push(json!({
                        "filename": resolved.filename,
                        "file_path": resolved.rel_path,
                        "mime_type": resolved.mime_type,
                    }));
                } else {
                    let Some(data_base64) = item
                        .data_base64
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                    else {
                        return failure(
                            StatusCode::UNPROCESSABLE_ENTITY,
                            "attachment requires data_base64 or file_path",
                            false,
                            None,
                        );
                    };
                    let mut map = Map::new();
                    map.insert("filename".to_string(), Value::String(item.filename.clone()));
                    map.insert(
                        "data_base64".to_string(),
                        Value::String(data_base64.to_string()),
                    );
                    if let Some(ref mime) = item.mime_type {
                        if !mime.is_empty() {
                            map.insert("mime_type".to_string(), Value::String(mime.clone()));
                        }
                    }
                    payload_attachments.push(Value::Object(map));
                }
            }

            let send_result = match &channel {
                Channel::Personal(personal) => {
                    let is_group = body
                        .metadata
                        .get("thread_type")
                        .map(String::as_str)
                        == Some(THREAD_GROUP)
                        || matches!(
                            body.metadata
                                .get("is_group")
                                .map(|s| s.to_ascii_lowercase())
                                .as_deref(),
                            Some("1" | "true")
                        );
                    let proactive = !matches!(
                        body.metadata
                            .get(PROACTIVE)
                            .map(|s| s.to_ascii_lowercase())
                            .as_deref(),
                        Some("0" | "false")
                    );
                    let tag_all = matches!(
                        body.metadata
                            .get("tag_all")
                            .map(|s| s.to_ascii_lowercase())
                            .as_deref(),
                        Some("1" | "true")
                    );
                    personal
                        .send_attachments(
                            &body.conversation_id,
                            &body.text,
                            &payload_attachments,
                            is_group,
                            proactive,
                            tag_all,
                        )
                        .await
                        .map(|ans| ans.get("msg_id").cloned().unwrap_or(Value::Null))
                }
                Channel::Oa(oa) => oa
                    .send_attachments(&body.conversation_id, &body.text, &payload_attachments)
                    .await
                    .map(|ans| ans.get("msg_id").cloned().unwrap_or(Value::Null)),
                Channel::Bot(_) => {
                    return failure(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "bot channels cannot send attachments",
                        false,
                        None,
                    );
                }
            };

            let msg_id = match send_result {
                Ok(id) => id,
                Err(err) => {
                    let status_code = if err.retryable {
                        StatusCode::SERVICE_UNAVAILABLE
                    } else {
                        StatusCode::UNPROCESSABLE_ENTITY
                    };
                    return failure(status_code, &err.message, err.retryable, err.retry_after_s);
                }
            };
            let _ = self
                .inner
                .store
                .put(
                    &delivery_key,
                    &json!({
                        "at": now_secs_f64(),
                        "parts": 1,
                        "msg_id": msg_id,
                        "attachments": body.attachments.len(),
                    }),
                )
                .await;

            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "sent": 1,
                    "msg_id": msg_id,
                    "attachments": body.attachments.len(),
                })),
            )
                .into_response()
        };

        drop(lock_guard);
        response
    }

    pub async fn action_catalog(&self) -> Response {
        match self.inner.service.action_catalog().await {
            Ok(payload) => (StatusCode::OK, Json(payload)).into_response(),
            Err(err) => bridge_error_response(&err),
        }
    }

    pub async fn execute_action(&self, body: ExecuteActionBody) -> Response {
        let account_id = body
            .account_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let action = body.action.trim();
        match self
            .inner
            .service
            .execute_action(account_id, action, &body.args, body.proactive)
            .await
        {
            Ok(payload) => (StatusCode::OK, Json(payload)).into_response(),
            Err(err) => bridge_error_response(&err),
        }
    }

    pub async fn recent_events(&self, body: EventsQueryBody) -> Response {
        let account_id = body
            .account_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let kind = body
            .kind
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let limit = body.limit.clamp(1, 200);
        match self
            .inner
            .service
            .recent_events(account_id, kind, limit)
            .await
        {
            Ok(payload) => (StatusCode::OK, Json(payload)).into_response(),
            Err(err) => bridge_error_response(&err),
        }
    }

    pub async fn prune(&self) -> usize {
        let mut gone = 0usize;
        let cutoff = now_secs_f64() - KEEP_DELIVERY_S;
        let rows = match self.inner.store.list(DELIVERY, MAX_LIST).await {
            Ok(rows) => rows,
            Err(_) => return 0,
        };
        for (key, record) in rows {
            let at = record
                .as_object()
                .and_then(|obj| obj.get("at"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            if record.is_object() && at < cutoff {
                if self.inner.store.delete(&key).await == Ok(true) {
                    gone += 1;
                }
            }
        }
        gone
    }
}

#[derive(Clone)]
struct CallbackState {
    config: Config,
    sender: Sender,
}

fn check_signature(
    state: &CallbackState,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<(), Response> {
    if !verify_connector(
        &state.config.connector_key,
        &state.config.connector_name,
        headers,
        method.as_str(),
        uri.path(),
        body,
        now_unix_secs(),
    ) {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "detail": "unauthorized" })),
        )
            .into_response());
    }
    Ok(())
}

async fn handle_health(
    State(state): State<CallbackState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_signature(&state, &method, &uri, &headers, &body) {
        return resp;
    }
    (StatusCode::OK, Json(json!({}))).into_response()
}

async fn handle_send(
    State(state): State<CallbackState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_signature(&state, &method, &uri, &headers, &body) {
        return resp;
    }
    let parsed: SendBody = match serde_json::from_slice(&body) {
        Ok(val) => val,
        Err(_) => {
            return failure(
                StatusCode::UNPROCESSABLE_ENTITY,
                "the body is not a send request",
                false,
                None,
            );
        }
    };
    if !parsed.validate() {
        return failure(
            StatusCode::UNPROCESSABLE_ENTITY,
            "the body is not a send request",
            false,
            None,
        );
    }
    state.sender.send(parsed).await
}

async fn handle_typing(
    State(state): State<CallbackState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_signature(&state, &method, &uri, &headers, &body) {
        return resp;
    }
    if let Ok(parsed) = serde_json::from_slice::<TypingBody>(&body) {
        if parsed.validate() {
            state.sender.typing(parsed).await;
        }
    }
    (StatusCode::OK, Json(json!({}))).into_response()
}

async fn handle_groups(
    State(state): State<CallbackState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_signature(&state, &method, &uri, &headers, &body) {
        return resp;
    }
    let slice = if body.is_empty() {
        b"{}".as_slice()
    } else {
        body.as_ref()
    };
    let parsed: GroupsBody = match serde_json::from_slice(slice) {
        Ok(val) => val,
        Err(_) => {
            return failure(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid groups query",
                false,
                None,
            );
        }
    };
    if !parsed.validate() {
        return failure(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid groups query",
            false,
            None,
        );
    }
    state.sender.groups(parsed).await
}

async fn handle_group_messages(
    State(state): State<CallbackState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_signature(&state, &method, &uri, &headers, &body) {
        return resp;
    }
    let parsed: GroupMessagesBody = match serde_json::from_slice(&body) {
        Ok(val) => val,
        Err(_) => {
            return failure(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid group messages query",
                false,
                None,
            );
        }
    };
    if !parsed.validate() {
        return failure(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid group messages query",
            false,
            None,
        );
    }
    state.sender.group_messages(parsed).await
}

async fn handle_send_attachment(
    State(state): State<CallbackState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_signature(&state, &method, &uri, &headers, &body) {
        return resp;
    }
    let parsed: SendAttachmentBody = match serde_json::from_slice(&body) {
        Ok(val) => val,
        Err(_) => {
            return failure(
                StatusCode::UNPROCESSABLE_ENTITY,
                "the body is not an attachment send request",
                false,
                None,
            );
        }
    };
    if !parsed.validate() {
        return failure(
            StatusCode::UNPROCESSABLE_ENTITY,
            "the body is not an attachment send request",
            false,
            None,
        );
    }
    state.sender.send_attachment(parsed).await
}

async fn handle_action_catalog(
    State(state): State<CallbackState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_signature(&state, &method, &uri, &headers, &body) {
        return resp;
    }
    state.sender.action_catalog().await
}

async fn handle_execute_action(
    State(state): State<CallbackState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_signature(&state, &method, &uri, &headers, &body) {
        return resp;
    }
    let parsed: ExecuteActionBody = match serde_json::from_slice(&body) {
        Ok(val) => val,
        Err(_) => {
            return failure(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid execute action request",
                false,
                None,
            );
        }
    };
    if !parsed.validate() {
        return failure(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid execute action request",
            false,
            None,
        );
    }
    state.sender.execute_action(parsed).await
}

async fn handle_events(
    State(state): State<CallbackState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_signature(&state, &method, &uri, &headers, &body) {
        return resp;
    }
    let slice = if body.is_empty() {
        b"{}".as_slice()
    } else {
        body.as_ref()
    };
    let parsed: EventsQueryBody = match serde_json::from_slice(slice) {
        Ok(val) => val,
        Err(_) => {
            return failure(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid events query",
                false,
                None,
            );
        }
    };
    if !parsed.validate() {
        return failure(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid events query",
            false,
            None,
        );
    }
    state.sender.recent_events(parsed).await
}

pub fn callback_router(config: Config, sender: Sender) -> Router {
    let state = CallbackState { config, sender };
    Router::new()
        .route("/health", get(handle_health))
        .route("/send", post(handle_send))
        .route("/typing", post(handle_typing))
        .route("/groups", post(handle_groups))
        .route("/group-messages", post(handle_group_messages))
        .route("/send-attachment", post(handle_send_attachment))
        .route("/actions/catalog", post(handle_action_catalog))
        .route("/actions/execute", post(handle_execute_action))
        .route("/events", post(handle_events))
        .with_state(state)
}
