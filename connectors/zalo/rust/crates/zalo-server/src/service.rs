//! Runtime service coordinating Zalo Bot & Personal channels, Bun bridge supervisor,
//! contact/group/friend stores, and local media archive.

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};
use zalo_bridge_api::{
    parse_personal_message, BridgeAccountApi, BridgeClient, BridgeSupervisor,
    ParsedPersonalInbound, ZaloBridgeError,
};
use zalo_channels::{
    channel_name, ArchiveFn, BridgeGetterFn, Channel, HeardFn, OaAcceptFn, OaHandover, OaSeenFn,
    ObserveFn, ReceiveFn, SecretLoaderFn, ZaloBotChannel, ZaloBotChannelConfig, ZaloOaChannel, ZaloOaChannelConfig,
    ZaloPersonalChannel, ZaloPersonalChannelConfig, DEFAULT_BACKOFF_S, ECHO_WAIT_S,
};
use zalo_oa_api::{OaStoredCredentials, PersistCredentialsFn};
use zalo_crypto_store::{Config, Seal, Store, MAX_VALUE_BYTES};
use zalo_domain::{
    keeps_chat, should_respond, to_observed, AccountConfig, ChannelKind, GroupOut, InboundMessage,
    ZaloInbound, IMAGE_ONLY,
};
use zalo_persistence::{
    auto_accept_round, group_name, handle_friend_event, AccountStore, AgentClient, ContactBook,
    FriendRequests, GroupNames, MediaArchive, SWEEP_EVERY_S,
};

pub const SYNC_EVERY_S: u64 = 15;
pub const START_TIMEOUT_S: u64 = 30;
pub const START_RETRY_S: u64 = 30;
pub const HOOK_PREFIX: &str = "/v1/hooks/zalo";
pub const LOCKED_OUT: &[&str] = &["logged_out", "session_dead", "blocked"];
pub const GROUP_HIST_PREFIX: &str = "group_hist:";
pub const GROUP_HIST_MAX: usize = 200;
pub const RECENT_EVENTS_MAX: usize = 200;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct GroupHistoryEntry {
    #[serde(default)]
    msg_id: String,
    #[serde(default)]
    cli_msg_id: String,
    #[serde(default)]
    sender_id: String,
    #[serde(default)]
    sender_name: String,
    #[serde(default)]
    is_self: bool,
    #[serde(default)]
    ts_ms: i64,
    #[serde(default)]
    msg_type: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    quote: Value,
}

impl GroupHistoryEntry {
    fn from_inbound(msg: &ZaloInbound) -> Self {
        let raw_msg_id = value_to_opt_str(msg.raw.get("msgId"));
        let msg_id = sanitize_str(if !raw_msg_id.is_empty() {
            &raw_msg_id
        } else {
            &msg.message_id
        });
        let cli_msg_id = sanitize_str(&value_to_opt_str(msg.raw.get("cliMsgId")));
        let ts_ms = parse_ts_ms(msg.raw.get("ts")).unwrap_or_else(|| Utc::now().timestamp_millis());
        let msg_type = sanitize_str(&value_to_opt_str(msg.raw.get("msgType")));
        let text = if !msg.text.trim().is_empty() {
            sanitize_str(&msg.text)
        } else if !msg.image_urls.is_empty() {
            IMAGE_ONLY.to_string()
        } else {
            String::new()
        };
        let quote = msg
            .raw
            .get("quote")
            .filter(|v| !v.is_null())
            .map(sanitize_json_value)
            .unwrap_or(Value::Null);
        Self {
            msg_id,
            cli_msg_id,
            sender_id: sanitize_str(&msg.sender_id),
            sender_name: sanitize_str(&msg.sender_name),
            is_self: msg.is_self,
            ts_ms,
            msg_type,
            text,
            quote,
        }
    }

    fn from_parsed(parsed: &ParsedPersonalInbound) -> Self {
        let raw_msg_id = value_to_opt_str(parsed.raw.get("msgId"));
        let msg_id = sanitize_str(if !raw_msg_id.is_empty() {
            &raw_msg_id
        } else {
            &parsed.message_id
        });
        let cli_msg_id = sanitize_str(&value_to_opt_str(parsed.raw.get("cliMsgId")));
        let ts_ms =
            parse_ts_ms(parsed.raw.get("ts")).unwrap_or_else(|| Utc::now().timestamp_millis());
        let msg_type = sanitize_str(&value_to_opt_str(parsed.raw.get("msgType")));
        let text = if !parsed.text.trim().is_empty() {
            sanitize_str(&parsed.text)
        } else if !parsed.image_urls.is_empty() {
            IMAGE_ONLY.to_string()
        } else {
            String::new()
        };
        let quote = parsed
            .raw
            .get("quote")
            .filter(|v| !v.is_null())
            .map(sanitize_json_value)
            .unwrap_or(Value::Null);
        Self {
            msg_id,
            cli_msg_id,
            sender_id: sanitize_str(&parsed.sender_id),
            sender_name: sanitize_str(&parsed.sender_name),
            is_self: parsed.is_self,
            ts_ms,
            msg_type,
            text,
            quote,
        }
    }

    fn from_bridge_value(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let msg_id = sanitize_str(&first_non_empty_str(obj, &["msg_id", "msgId", "message_id"]));
        let cli_msg_id = sanitize_str(&first_non_empty_str(obj, &["cli_msg_id", "cliMsgId"]));
        let sender_id = sanitize_str(&first_non_empty_str(
            obj,
            &["sender_id", "uidFrom", "senderId"],
        ));
        let sender_name = sanitize_str(&first_non_empty_str(
            obj,
            &["sender_name", "dName", "senderName"],
        ));
        let is_self = obj
            .get("is_self")
            .or_else(|| obj.get("isSelf"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let ts_ms = parse_ts_ms(obj.get("ts_ms").or_else(|| obj.get("ts"))).unwrap_or(0);
        let msg_type = sanitize_str(&first_non_empty_str(obj, &["msg_type", "msgType"]));
        let text = sanitize_str(&extract_bridge_text(obj));
        let quote = obj
            .get("quote")
            .filter(|v| !v.is_null())
            .map(sanitize_json_value)
            .unwrap_or(Value::Null);
        if msg_id.is_empty() && cli_msg_id.is_empty() && text.trim().is_empty() {
            return None;
        }
        Some(Self {
            msg_id,
            cli_msg_id,
            sender_id,
            sender_name,
            is_self,
            ts_ms,
            msg_type,
            text,
            quote,
        })
    }

    fn completeness(&self) -> usize {
        let mut score = 0usize;
        if !self.msg_id.is_empty() {
            score += 4;
        }
        if !self.cli_msg_id.is_empty() {
            score += 2;
        }
        if !self.sender_id.is_empty() {
            score += 2;
        }
        if !self.sender_name.is_empty() {
            score += 3;
        }
        if self.ts_ms > 0 {
            score += 2;
        }
        if !self.msg_type.is_empty() {
            score += 1;
        }
        if !self.text.trim().is_empty() {
            score += 4;
        }
        if !self.quote.is_null() {
            score += 2;
        }
        score
    }

    fn matches(&self, other: &Self) -> bool {
        if !self.msg_id.is_empty() && !other.msg_id.is_empty() {
            return self.msg_id == other.msg_id;
        }
        if !self.cli_msg_id.is_empty() && !other.cli_msg_id.is_empty() {
            return self.cli_msg_id == other.cli_msg_id;
        }
        if self.msg_id.is_empty()
            && other.msg_id.is_empty()
            && self.cli_msg_id.is_empty()
            && other.cli_msg_id.is_empty()
        {
            return self.ts_ms == other.ts_ms
                && self.sender_id == other.sender_id
                && self.text == other.text;
        }
        false
    }

    fn merge_with(self, other: Self) -> Self {
        let (mut primary, secondary) = if other.completeness() > self.completeness()
            || (other.completeness() == self.completeness() && other.text.len() > self.text.len())
        {
            (other, self)
        } else {
            (self, other)
        };
        if primary.msg_id.is_empty() {
            primary.msg_id = secondary.msg_id;
        }
        if primary.cli_msg_id.is_empty() {
            primary.cli_msg_id = secondary.cli_msg_id;
        }
        if primary.sender_id.is_empty() {
            primary.sender_id = secondary.sender_id;
        }
        if primary.sender_name.is_empty() {
            primary.sender_name = secondary.sender_name;
        }
        primary.is_self = primary.is_self || secondary.is_self;
        if primary.ts_ms <= 0 {
            primary.ts_ms = secondary.ts_ms;
        }
        if primary.msg_type.is_empty() {
            primary.msg_type = secondary.msg_type;
        }
        if primary.text.trim().is_empty() && !secondary.text.trim().is_empty() {
            primary.text = secondary.text;
        }
        if primary.quote.is_null() && !secondary.quote.is_null() {
            primary.quote = secondary.quote;
        }
        primary
    }
}

pub const LUAT_KENH_BOT: &str = "Bạn đang trả lời qua TÀI KHOẢN BOT của Zalo. Kênh này chỉ hiện chữ thường (không in đậm, không tiêu đề) và mỗi tin tối đa 2000 ký tự. Kênh này KHÔNG gửi được file, tài liệu, ảnh tự tạo, video, không thả được cảm xúc, không tag được ai trong nhóm và không xem được thành viên nhóm - đó là giới hạn của nền tảng Zalo, KHÔNG phải bạn bị lỗi. Ai nhờ mấy việc đó thì nói thẳng là tài khoản bot không làm được.";

pub const LUAT_KENH_OA: &str = "Bạn đang trả lời qua ZALO OFFICIAL ACCOUNT (OA v3). Hỗ trợ chat 1:1, tối đa 2000 ký tự chữ thường và gửi ảnh/tệp OpenAPI v3; không hỗ trợ nhóm chat hay thả cảm xúc.";

pub fn is_locked_out(state: Option<&str>) -> bool {
    state.is_some_and(|s| LOCKED_OUT.contains(&s))
}

#[derive(Debug)]
pub enum SyncGroupsError {
    NotRunning,
    Bridge(ZaloBridgeError),
    Storage(String),
}

struct StartStatus {
    started: bool,
    error: Option<String>,
    retry_at: Option<Instant>,
}

struct RunningEntry {
    channel: Channel,
    digest: String,
    status: Mutex<StartStatus>,
}

impl RunningEntry {
    fn new(channel: Channel, digest: String) -> Self {
        Self {
            channel,
            digest,
            status: Mutex::new(StartStatus {
                started: false,
                error: None,
                retry_at: None,
            }),
        }
    }
}

struct ZaloServiceInner {
    config: Config,
    agent: AgentClient,
    raw_store: Store,
    store: AccountStore,
    contacts: ContactBook,
    groups: GroupNames,
    friend_requests: FriendRequests,
    media: MediaArchive,
    bridge: Arc<BridgeSupervisor>,
    channels: RwLock<HashMap<String, Arc<RunningEntry>>>,
    accounts: RwLock<HashMap<String, AccountConfig>>,
    states: RwLock<HashMap<String, String>>,
    sync_lock: tokio::sync::Mutex<()>,
    start_lock: tokio::sync::Mutex<()>,
    history_lock: tokio::sync::Mutex<()>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    jobs: Mutex<Vec<JoinHandle<()>>>,
    install: Mutex<Option<JoinHandle<()>>>,
    groups_asked: Mutex<HashSet<(String, String)>>,
    recent_events: Mutex<HashMap<String, VecDeque<Value>>>,
}

#[derive(Clone)]
pub struct ZaloService {
    inner: Arc<ZaloServiceInner>,
}

impl ZaloService {
    pub fn new(
        config: Config,
        raw_store: Store,
        seal: Seal,
        agent: AgentClient,
    ) -> Result<Self, String> {
        std::fs::create_dir_all(&config.data_dir)
            .map_err(|err| format!("failed to create data_dir: {err}"))?;
        let _ = std::fs::create_dir_all(&config.shared_media_dir);

        let store = AccountStore::new(raw_store.clone(), seal);
        let contacts = ContactBook::new(raw_store.clone());
        let groups = GroupNames::new(raw_store.clone());
        let friend_requests = FriendRequests::new(raw_store.clone());
        let media = MediaArchive::new(raw_store.clone(), config.data_dir.join("media"))?;

        let weak_holder: Arc<OnceLock<Weak<ZaloServiceInner>>> = Arc::new(OnceLock::new());
        let weak_for_restart = Arc::clone(&weak_holder);
        let on_restart: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(weak) = weak_for_restart.get() {
                if let Some(inner) = weak.upgrade() {
                    let svc = ZaloService { inner };
                    svc.soon_sync();
                }
            }
        });

        let bridge = Arc::new(BridgeSupervisor::new(
            config.data_dir.clone(),
            format!("http://127.0.0.1:{}", config.port),
            Some(config.bridge_dir.clone()),
            on_restart,
        ));

        let inner = Arc::new(ZaloServiceInner {
            config,
            agent,
            raw_store,
            store,
            contacts,
            groups,
            friend_requests,
            media,
            bridge,
            channels: RwLock::new(HashMap::new()),
            accounts: RwLock::new(HashMap::new()),
            states: RwLock::new(HashMap::new()),
            sync_lock: tokio::sync::Mutex::new(()),
            start_lock: tokio::sync::Mutex::new(()),
            history_lock: tokio::sync::Mutex::new(()),
            tasks: Mutex::new(Vec::new()),
            jobs: Mutex::new(Vec::new()),
            install: Mutex::new(None),
            groups_asked: Mutex::new(HashSet::new()),
            recent_events: Mutex::new(HashMap::new()),
        });

        let _ = weak_holder.set(Arc::downgrade(&inner));
        Ok(Self { inner })
    }

    pub fn config(&self) -> &Config {
        &self.inner.config
    }

    pub fn store(&self) -> &AccountStore {
        &self.inner.store
    }

    pub fn contacts(&self) -> &ContactBook {
        &self.inner.contacts
    }

    pub fn groups(&self) -> &GroupNames {
        &self.inner.groups
    }

    pub fn friend_requests(&self) -> &FriendRequests {
        &self.inner.friend_requests
    }

    pub fn media(&self) -> &MediaArchive {
        &self.inner.media
    }

    pub fn bridge(&self) -> &BridgeSupervisor {
        &self.inner.bridge
    }

    pub fn start(&self) {
        let svc_sync = self.clone();
        let sync_job = tokio::spawn(async move {
            svc_sync.keep_in_sync().await;
        });

        let svc_bridge = self.clone();
        let bridge_supervisor = Arc::clone(&self.inner.bridge);
        let wanted: Arc<dyn Fn() -> bool + Send + Sync> =
            Arc::new(move || svc_bridge.bridge_wanted());
        let bridge_job = tokio::spawn(async move {
            bridge_supervisor.keep_running(wanted).await;
        });

        let svc_friends = self.clone();
        let friends_job = tokio::spawn(async move {
            svc_friends.keep_accepting().await;
        });

        let mut jobs = self.inner.jobs.lock().unwrap_or_else(|e| e.into_inner());
        jobs.push(sync_job);
        jobs.push(bridge_job);
        jobs.push(friends_job);
    }

    pub async fn close(&self) {
        let jobs: Vec<JoinHandle<()>> = {
            let mut guard = self.inner.jobs.lock().unwrap_or_else(|e| e.into_inner());
            guard.drain(..).collect()
        };
        let tasks: Vec<JoinHandle<()>> = {
            let mut guard = self.inner.tasks.lock().unwrap_or_else(|e| e.into_inner());
            guard.drain(..).collect()
        };
        let install = {
            let mut guard = self.inner.install.lock().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };

        for job in &jobs {
            job.abort();
        }
        for task in &tasks {
            task.abort();
        }
        if let Some(ref handle) = install {
            handle.abort();
        }
        for job in jobs {
            let _ = job.await;
        }
        for task in tasks {
            let _ = task.await;
        }
        if let Some(handle) = install {
            let _ = handle.await;
        }

        let account_ids: Vec<String> = {
            let guard = self.inner.channels.read().unwrap_or_else(|e| e.into_inner());
            guard.keys().cloned().collect()
        };
        for account_id in account_ids {
            self.drop_channel(&account_id, false).await;
        }
        self.inner.bridge.stop().await;
    }

    // --- channels ---

    pub async fn sync(&self) {
        {
            let _guard = self.inner.sync_lock.lock().await;
            let list = match self.inner.store.list().await {
                Ok(items) => items,
                Err(err) => {
                    warn!("Zalo accounts could not be synced ({})", err);
                    return;
                }
            };

            let accounts: HashMap<String, AccountConfig> =
                list.into_iter().map(|a| (a.id.clone(), a)).collect();

            let next_channel_names: HashSet<String> =
                accounts.values().map(|a| channel_name(&a.id)).collect();
            let removed_names: Vec<String> = {
                let current = self.inner.accounts.read().unwrap_or_else(|e| e.into_inner());
                current
                    .keys()
                    .filter(|name| !next_channel_names.contains(*name))
                    .cloned()
                    .collect()
            };
            for name in removed_names {
                self.inner.agent.forget_channel(&name).await;
            }

            {
                let mut map = self.inner.accounts.write().unwrap_or_else(|e| e.into_inner());
                *map = accounts
                    .values()
                    .map(|a| (channel_name(&a.id), a.clone()))
                    .collect();
            }

            let mut new_states = HashMap::new();
            for account in accounts.values() {
                if let Ok(Some(state)) = self.inner.store.state(&account.id).await {
                    new_states.insert(account.id.clone(), state);
                }
            }
            {
                let mut states = self.inner.states.write().unwrap_or_else(|e| e.into_inner());
                *states = new_states;
            }

            let existing_channels: Vec<(String, Arc<RunningEntry>)> = {
                let guard = self.inner.channels.read().unwrap_or_else(|e| e.into_inner());
                guard
                    .iter()
                    .map(|(id, run)| (id.clone(), Arc::clone(run)))
                    .collect()
            };

            for (account_id, run) in existing_channels {
                let account = accounts.get(&account_id);
                let wanted = match self.wanted(account).await {
                    Ok(wanted) => wanted,
                    Err(err) => {
                        // Unknown is not unwanted: the channel may hold tokens not stored yet.
                        warn!("Zalo account {} was not checked ({})", account_id, err);
                        continue;
                    }
                };
                let unchanged = wanted
                    .as_ref()
                    .is_some_and(|(_, digest)| digest == &run.digest);
                if !unchanged {
                    self.drop_channel(&account_id, true).await;
                } else if let Some(acc) = account {
                    run.channel.set_account(acc.clone());
                    self.announce(&run.channel);
                }
            }

            for (account_id, account) in &accounts {
                let already_present = {
                    let guard = self.inner.channels.read().unwrap_or_else(|e| e.into_inner());
                    guard.contains_key(account_id)
                };
                if already_present {
                    continue;
                }
                match self.wanted(Some(account)).await {
                    Ok(Some((secret, digest))) => {
                        self.create_channel(account.clone(), secret, digest);
                    }
                    Ok(None) => {}
                    Err(err) => warn!("Zalo account {} was not checked ({})", account_id, err),
                }
            }
        }

        let svc = self.clone();
        self.background(async move {
            svc.start_pending().await;
        });
    }

    pub fn running(&self, account_id: &str) -> bool {
        let guard = self.inner.channels.read().unwrap_or_else(|e| e.into_inner());
        guard
            .get(account_id)
            .is_some_and(|run| run.channel.listening())
    }

    pub fn state(&self, account_id: &str) -> Option<String> {
        let guard = self.inner.states.read().unwrap_or_else(|e| e.into_inner());
        guard.get(account_id).cloned()
    }

    pub fn channel_state(&self, channel: &str) -> (bool, Option<Channel>) {
        let account_id = {
            let guard = self.inner.accounts.read().unwrap_or_else(|e| e.into_inner());
            guard.get(channel).map(|a| a.id.clone())
        };
        let Some(account_id) = account_id else {
            return (false, None);
        };
        let guard = self.inner.channels.read().unwrap_or_else(|e| e.into_inner());
        let running = guard
            .get(&account_id)
            .filter(|run| run.channel.listening())
            .map(|run| run.channel.clone());
        (true, running)
    }

    pub fn bot_channel(&self, account_id: &str) -> Option<Arc<ZaloBotChannel>> {
        let guard = self.inner.channels.read().unwrap_or_else(|e| e.into_inner());
        guard
            .get(account_id)
            .and_then(|run| run.channel.as_bot().cloned())
    }

    pub fn personal_channel(&self, account_id: &str) -> Option<Arc<ZaloPersonalChannel>> {
        let guard = self.inner.channels.read().unwrap_or_else(|e| e.into_inner());
        guard
            .get(account_id)
            .and_then(|run| run.channel.as_personal().cloned())
    }

    pub fn oa_channel(&self, account_id: &str) -> Option<Arc<ZaloOaChannel>> {
        let guard = self.inner.channels.read().unwrap_or_else(|e| e.into_inner());
        guard
            .get(account_id)
            .and_then(|run| run.channel.as_oa().cloned())
    }

    pub fn channel_for_account(&self, account_id: &str) -> Option<Channel> {
        let guard = self.inner.channels.read().unwrap_or_else(|e| e.into_inner());
        guard.get(account_id).map(|run| run.channel.clone())
    }

    pub fn start_error(&self, account_id: &str) -> Option<String> {
        let entry = {
            let guard = self.inner.channels.read().unwrap_or_else(|e| e.into_inner());
            guard.get(account_id).cloned()
        }?;
        let status = entry.status.lock().unwrap_or_else(|e| e.into_inner());
        status.error.clone()
    }

    pub fn personal_api(&self, account_id: &str) -> Option<BridgeAccountApi> {
        self.personal_channel(account_id).and_then(|ch| ch.api())
    }

    fn resolve_bridge_client(&self) -> Result<BridgeClient, ZaloBridgeError> {
        self.inner.bridge.client().ok_or_else(|| {
            ZaloBridgeError::new("bridge_disabled", "Cầu nối Zalo cá nhân chưa sẵn sàng", None)
        })
    }

    fn resolve_personal_api(
        &self,
        account_id: Option<&str>,
    ) -> Result<(String, BridgeAccountApi), ZaloBridgeError> {
        let normalized = account_id
            .map(str::trim)
            .map(|raw| raw.strip_prefix("zalo-").unwrap_or(raw).trim())
            .filter(|s| !s.is_empty());

        if let Some(acc_id) = normalized {
            let api = self.personal_api(acc_id).ok_or_else(|| {
                ZaloBridgeError::new(
                    "not_running",
                    format!("Tài khoản Zalo '{acc_id}' chưa chạy hoặc không phải nick cá nhân"),
                    None,
                )
            })?;
            return Ok((acc_id.to_string(), api));
        }

        let mut candidates: Vec<(String, BridgeAccountApi)> = {
            let guard = self.inner.channels.read().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .filter_map(|(id, run)| {
                    let personal = run.channel.as_personal()?;
                    if personal.account().channel != ChannelKind::ZaloPersonal {
                        return None;
                    }
                    let api = personal.api()?;
                    Some((id.clone(), api))
                })
                .collect()
        };
        candidates.sort_by(|a, b| a.0.cmp(&b.0));
        candidates.into_iter().next().ok_or_else(|| {
            ZaloBridgeError::new(
                "not_running",
                "Chưa có tài khoản Zalo cá nhân nào đang chạy",
                None,
            )
        })
    }

    fn push_recent_event(&self, account_id: &str, event: Value) {
        let sanitized = sanitize_json_value(&event);
        let mut guard = self
            .inner
            .recent_events
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let queue = guard.entry(account_id.to_string()).or_default();
        queue.push_front(sanitized);
        while queue.len() > RECENT_EVENTS_MAX {
            queue.pop_back();
        }
    }

    pub fn record_oa_event(&self, account_id: &str, event: Value) {
        self.push_recent_event(account_id, event);
    }

    pub async fn action_catalog(&self) -> Result<Value, ZaloBridgeError> {
        let bridge = self.resolve_bridge_client()?;
        let catalog = bridge.list_action_catalog().await?;

        let mut personal_apis: Vec<(String, BridgeAccountApi)> = {
            let guard = self.inner.channels.read().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .filter_map(|(id, run)| {
                    let personal = run.channel.as_personal()?;
                    if personal.account().channel != ChannelKind::ZaloPersonal {
                        return None;
                    }
                    let api = personal.api()?;
                    Some((id.clone(), api))
                })
                .collect()
        };
        personal_apis.sort_by(|a, b| a.0.cmp(&b.0));

        let running_accounts: Vec<Value> = {
            let accounts_guard = self.inner.accounts.read().unwrap_or_else(|e| e.into_inner());
            personal_apis
                .into_iter()
                .map(|(acc_id, api)| {
                    let ch = format!("zalo-{acc_id}");
                    let label = accounts_guard
                        .get(&ch)
                        .map(|a| a.label.clone())
                        .unwrap_or_else(|| acc_id.clone());
                    json!({
                        "account_id": acc_id,
                        "channel": ch,
                        "label": label,
                        "own_id": api.own_id(),
                    })
                })
                .collect()
        };

        let actions = catalog
            .get("actions")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        let categories = catalog
            .get("categories")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        let total = catalog
            .get("total")
            .and_then(Value::as_u64)
            .unwrap_or_else(|| actions.as_array().map(|arr| arr.len() as u64).unwrap_or(0));

        Ok(json!({
            "ok": true,
            "total": total,
            "categories": categories,
            "actions": actions,
            "running_accounts": running_accounts,
        }))
    }

    pub async fn execute_action(
        &self,
        account_id: Option<&str>,
        action: &str,
        args: &[Value],
        proactive: bool,
    ) -> Result<Value, ZaloBridgeError> {
        let action_name = action.trim();
        if action_name.is_empty() {
            return Err(ZaloBridgeError::new(
                "bad_request",
                "Tên action không được để trống",
                None,
            ));
        }
        let (acc_id, api) = self.resolve_personal_api(account_id)?;
        let res = api.call_action(action_name, args, proactive).await?;
        Ok(json!({
            "ok": true,
            "account_id": acc_id,
            "channel": format!("zalo-{acc_id}"),
            "action": res.get("action").cloned().unwrap_or_else(|| json!(action_name)),
            "category": res.get("category").cloned().unwrap_or(Value::Null),
            "kind": res.get("kind").cloned().unwrap_or(Value::Null),
            "data": res.get("data").cloned().unwrap_or(Value::Null),
        }))
    }

    pub async fn recent_events(
        &self,
        account_id: Option<&str>,
        kind: Option<&str>,
        limit: usize,
    ) -> Result<Value, ZaloBridgeError> {
        let limit = limit.clamp(1, RECENT_EVENTS_MAX);
        let kind_filter = kind.map(str::trim).filter(|s| !s.is_empty());
        let (acc_id, api) = self.resolve_personal_api(account_id)?;

        let bridge_events = match api.get_recent_events(kind_filter, limit).await {
            Ok(items) => items,
            Err(err) => {
                debug!(
                    "personal account {}: get_recent_events failed ({}: {}), falling back to local buffer",
                    acc_id, err.kind, err.message
                );
                Vec::new()
            }
        };

        let local_events: Vec<Value> = {
            let guard = self
                .inner
                .recent_events
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard
                .get(&acc_id)
                .map(|queue| {
                    queue
                        .iter()
                        .filter(|ev| match kind_filter {
                            Some(expected) => event_kind(ev) == expected,
                            None => true,
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        };

        let events = merge_recent_events(bridge_events, local_events, kind_filter, limit);
        Ok(json!({
            "ok": true,
            "account_id": acc_id,
            "channel": format!("zalo-{acc_id}"),
            "total": events.len(),
            "events": events,
        }))
    }

    pub async fn local_recent_events(
        &self,
        account_id: Option<&str>,
        kind: Option<&str>,
        limit: usize,
    ) -> Value {
        let limit = limit.clamp(1, RECENT_EVENTS_MAX);
        let kind_filter = kind.map(str::trim).filter(|s| !s.is_empty());
        let normalized_account = account_id
            .map(str::trim)
            .map(|raw| raw.strip_prefix("zalo-").unwrap_or(raw).trim())
            .filter(|s| !s.is_empty());

        let local_events: Vec<Value> = {
            let guard = self
                .inner
                .recent_events
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match normalized_account {
                Some(acc_id) => guard
                    .get(acc_id)
                    .map(|queue| {
                        queue
                            .iter()
                            .filter(|ev| match kind_filter {
                                Some(expected) => event_kind(ev) == expected,
                                None => true,
                            })
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default(),
                None => guard
                    .values()
                    .flat_map(|queue| queue.iter())
                    .filter(|ev| match kind_filter {
                        Some(expected) => event_kind(ev) == expected,
                        None => true,
                    })
                    .cloned()
                    .collect(),
            }
        };

        let mut bridge_events: Vec<Value> = Vec::new();
        let personal_apis: Vec<(String, BridgeAccountApi)> = match normalized_account {
            Some(acc_id) => self
                .personal_api(acc_id)
                .map(|api| vec![(acc_id.to_string(), api)])
                .unwrap_or_default(),
            None => {
                let mut apis: Vec<(String, BridgeAccountApi)> = {
                    let guard = self.inner.channels.read().unwrap_or_else(|e| e.into_inner());
                    guard
                        .iter()
                        .filter_map(|(id, run)| {
                            let personal = run.channel.as_personal()?;
                            if personal.account().channel != ChannelKind::ZaloPersonal {
                                return None;
                            }
                            let api = personal.api()?;
                            Some((id.clone(), api))
                        })
                        .collect()
                };
                apis.sort_by(|a, b| a.0.cmp(&b.0));
                apis
            }
        };

        for (acc_id, api) in personal_apis {
            match api.get_recent_events(kind_filter, limit).await {
                Ok(items) => bridge_events.extend(items),
                Err(err) => {
                    debug!(
                        "personal account {}: get_recent_events failed ({}: {}), falling back to local buffer",
                        acc_id, err.kind, err.message
                    );
                }
            }
        }

        let events = merge_recent_events(bridge_events, local_events, kind_filter, limit);
        json!({
            "ok": true,
            "account_id": normalized_account,
            "total": events.len(),
            "events": events,
        })
    }

    pub fn account_meta(&self, account_id: &str) -> (String, bool) {
        let label = {
            let guard = self.inner.accounts.read().unwrap_or_else(|e| e.into_inner());
            guard
                .get(&channel_name(account_id))
                .map(|a| a.label.clone())
                .unwrap_or_else(|| account_id.to_string())
        };
        (label, self.running(account_id))
    }

    pub async fn sync_groups(
        &self,
        account_id: Option<&str>,
    ) -> Result<Vec<GroupOut>, SyncGroupsError> {
        if let Some(acc_id) = account_id {
            let api = self
                .personal_api(acc_id)
                .ok_or(SyncGroupsError::NotRunning)?;
            let items = api.get_all_groups().await.map_err(SyncGroupsError::Bridge)?;
            for item in items {
                if let Some(tid) = item.get("thread_id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    let name = value_to_opt_str(item.get("name"));
                    let desc = value_to_opt_str(item.get("desc"));
                    if let Err(err) = self.inner.groups.set(acc_id, tid, &name, &desc).await {
                        return Err(SyncGroupsError::Storage(err));
                    }
                }
            }
            return self
                .inner
                .groups
                .list(Some(acc_id), false)
                .await
                .map_err(SyncGroupsError::Storage);
        }

        let acc_ids: Vec<String> = {
            let guard = self.inner.channels.read().unwrap_or_else(|e| e.into_inner());
            guard.keys().cloned().collect()
        };
        for acc_id in acc_ids {
            let Some(api) = self.personal_api(&acc_id) else {
                continue;
            };
            match api.get_all_groups().await {
                Ok(items) => {
                    for item in items {
                        if let Some(tid) = item
                            .get("thread_id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            let name = value_to_opt_str(item.get("name"));
                            let desc = value_to_opt_str(item.get("desc"));
                            let _ = self.inner.groups.set(&acc_id, tid, &name, &desc).await;
                        }
                    }
                }
                Err(err) => {
                    warn!(
                        "personal account {}: groups could not be synced ({})",
                        acc_id, err.kind
                    );
                }
            }
        }
        self.inner
            .groups
            .list(None, false)
            .await
            .map_err(SyncGroupsError::Storage)
    }

    pub async fn group_messages(
        &self,
        account_id: Option<&str>,
        thread_id: &str,
        limit: usize,
    ) -> Result<Value, String> {
        let tid = thread_id.trim();
        if tid.is_empty() {
            return Err("thread_id is required".to_string());
        }
        let acc_filter = account_id.map(str::trim).filter(|s| !s.is_empty());
        let effective_limit = limit.clamp(1, GROUP_HIST_MAX);

        let initial_groups = self.inner.groups.list(acc_filter, false).await?;
        let group = match self.pick_group(initial_groups, tid) {
            Some(found) => found,
            None => {
                if let Err(err) = self.sync_groups(acc_filter).await {
                    debug!("group_messages sync_groups skipped ({:?})", err);
                }
                let refreshed = self.inner.groups.list(acc_filter, false).await?;
                self.pick_group(refreshed, tid)
                    .ok_or_else(|| format!("group {tid} not found"))?
            }
        };

        let acc_id = group.account_id.clone();
        let running = self.running(&acc_id);

        let bridge_entries: Vec<GroupHistoryEntry> = match self.personal_api(&acc_id) {
            Some(api) => match api.get_group_history(tid, effective_limit).await {
                Ok(items) => items
                    .iter()
                    .filter_map(GroupHistoryEntry::from_bridge_value)
                    .collect(),
                Err(err) => {
                    warn!(
                        "personal account {}: get_group_history({}) failed ({}: {})",
                        acc_id, tid, err.kind, err.message
                    );
                    Vec::new()
                }
            },
            None => Vec::new(),
        };

        let merged = self
            .merge_group_history(&acc_id, &group.thread_id, bridge_entries)
            .await;

        let start = merged.len().saturating_sub(effective_limit);
        let messages: Vec<Value> = merged[start..]
            .iter()
            .filter_map(|entry| serde_json::to_value(entry).ok())
            .collect();

        Ok(json!({
            "channel": channel_name(&acc_id),
            "account_id": acc_id,
            "thread_id": group.thread_id,
            "group_name": group.name,
            "report_enabled": group.report_enabled,
            "running": running,
            "messages": messages,
        }))
    }

    fn pick_group(&self, groups: Vec<GroupOut>, thread_id: &str) -> Option<GroupOut> {
        let mut matches: Vec<GroupOut> = groups
            .into_iter()
            .filter(|g| g.thread_id == thread_id)
            .collect();
        if matches.is_empty() {
            return None;
        }
        if let Some(pos) = matches
            .iter()
            .position(|g| self.personal_api(&g.account_id).is_some())
        {
            return Some(matches.swap_remove(pos));
        }
        Some(matches.remove(0))
    }

    async fn load_group_history(&self, account_id: &str, thread_id: &str) -> Vec<GroupHistoryEntry> {
        let key = group_history_key(account_id, thread_id);
        match self.inner.raw_store.get(&key).await {
            Ok(Some(Value::Array(items))) => items
                .into_iter()
                .filter_map(|val| serde_json::from_value::<GroupHistoryEntry>(val).ok())
                .collect(),
            Ok(_) => Vec::new(),
            Err(err) => {
                warn!("failed to read {}: {}", key, err);
                Vec::new()
            }
        }
    }

    async fn save_group_history(
        &self,
        account_id: &str,
        thread_id: &str,
        entries: &[GroupHistoryEntry],
    ) {
        let key = group_history_key(account_id, thread_id);
        let mut trimmed: Vec<GroupHistoryEntry> = entries.to_vec();
        if trimmed.len() > GROUP_HIST_MAX {
            let drain = trimmed.len() - GROUP_HIST_MAX;
            trimmed.drain(..drain);
        }
        loop {
            let encoded = match serde_json::to_value(&trimmed) {
                Ok(val) => val,
                Err(err) => {
                    warn!("failed to serialize {}: {}", key, err);
                    return;
                }
            };
            let serialized_len = serde_json::to_string(&encoded).map(|s| s.len()).unwrap_or(0);
            if serialized_len <= MAX_VALUE_BYTES || trimmed.len() <= 1 {
                if serialized_len <= MAX_VALUE_BYTES {
                    if let Err(err) = self.inner.raw_store.put(&key, &encoded).await {
                        warn!("failed to store {}: {}", key, err);
                    }
                } else {
                    warn!("single group history entry exceeded MAX_VALUE_BYTES for {}", key);
                }
                return;
            }
            trimmed.remove(0);
        }
    }

    async fn merge_group_history(
        &self,
        account_id: &str,
        thread_id: &str,
        incoming: Vec<GroupHistoryEntry>,
    ) -> Vec<GroupHistoryEntry> {
        let _guard = self.inner.history_lock.lock().await;
        let stored = self.load_group_history(account_id, thread_id).await;
        let merged = merge_history_entries(stored.clone(), incoming);
        if merged != stored {
            self.save_group_history(account_id, thread_id, &merged).await;
        }
        merged
    }

    async fn record_group_history(
        &self,
        account_id: &str,
        thread_id: &str,
        entry: GroupHistoryEntry,
    ) {
        if account_id.is_empty() || thread_id.is_empty() {
            return;
        }
        let _ = self
            .merge_group_history(account_id, thread_id, vec![entry])
            .await;
    }

    /// The credential and digest of an account that should run; `Err` when the store cannot tell.
    async fn wanted(
        &self,
        account: Option<&AccountConfig>,
    ) -> Result<Option<(String, String)>, String> {
        let Some(account) = account.filter(|a| a.enabled) else {
            return Ok(None);
        };
        if account.channel == ChannelKind::ZaloPersonal {
            let locked = {
                let guard = self.inner.states.read().unwrap_or_else(|e| e.into_inner());
                is_locked_out(guard.get(&account.id).map(String::as_str))
            };
            if self.inner.bridge.client().is_none() || locked {
                return Ok(None);
            }
        }
        let Some(secret) = self.inner.store.secret(&account.id).await? else {
            return Ok(None);
        };
        let digest = match account.channel {
            ChannelKind::ZaloPersonal => {
                format!("{}:{}", self.inner.bridge.generation(), secret_digest(&secret))
            }
            ChannelKind::ZaloOa => zalo_oa_api::OaStoredCredentials::from_secret_json(&secret)
                .map(|c| c.identity_digest())
                .unwrap_or_else(|_| secret_digest(&secret)),
            ChannelKind::ZaloBot => secret_digest(&secret),
        };
        Ok(Some((secret, digest)))
    }

    fn create_channel(&self, account: AccountConfig, secret: String, digest: String) {
        let account_id = account.id.clone();

        let svc_heard = self.clone();
        let heard_cb: HeardFn = Arc::new(move |msg: ZaloInbound| {
            let svc = svc_heard.clone();
            Box::pin(async move {
                svc.heard(msg).await;
            })
        });

        let agent_observe = self.inner.agent.clone();
        let observe_cb: ObserveFn = Arc::new(move |observed| {
            let agent = agent_observe.clone();
            Box::pin(async move {
                agent.observed(observed).await;
            })
        });

        let channel = match account.channel {
            ChannelKind::ZaloBot => {
                let webhook_url = if self.inner.config.public_url.is_empty() {
                    None
                } else {
                    Some(format!(
                        "{}{HOOK_PREFIX}/bot/{}",
                        self.inner.config.public_url, account.id
                    ))
                };
                let cfg = ZaloBotChannelConfig {
                    account,
                    token: secret,
                    api_base: None,
                    client_factory: None,
                    webhook_url,
                    poll_timeout_s: self.inner.config.poll_timeout_s,
                    backoff_s: DEFAULT_BACKOFF_S,
                    heard: Some(heard_cb),
                    observe: Some(observe_cb),
                };
                Channel::Bot(Arc::new(ZaloBotChannel::new(cfg)))
            }
            ChannelKind::ZaloOa => {
                let credentials = match OaStoredCredentials::from_secret_json(&secret) {
                    Ok(creds) => creds,
                    Err(err) => {
                        warn!(
                            "Zalo OA account {} has invalid stored credentials ({})",
                            account_id, err
                        );
                        return;
                    }
                };

                let identity = credentials.identity_digest();
                let store_for_persist = self.inner.store.clone();
                let acc_id_for_persist = account_id.clone();
                let persist_credentials: PersistCredentialsFn =
                    Arc::new(move |creds: OaStoredCredentials| {
                        let store = store_for_persist.clone();
                        let acc_id = acc_id_for_persist.clone();
                        let identity = identity.clone();
                        Box::pin(async move {
                            let serialized = serde_json::to_string(&creds).map_err(|err| {
                                format!("failed to serialize OA credentials: {err}")
                            })?;
                            // A late save never replaces keys entered meanwhile.
                            let renewed = store
                                .renew_secret(&acc_id, &serialized, |stored| {
                                    OaStoredCredentials::from_secret_json(stored)
                                        .is_ok_and(|c| c.identity_digest() == identity)
                                })
                                .await?;
                            if !renewed {
                                info!(
                                    "Zalo OA account {}: refreshed tokens not stored, its keys were replaced or removed",
                                    acc_id
                                );
                            }
                            Ok(())
                        })
                    });

                let media_for_archive = self.inner.media.clone();
                let archive_cb: ArchiveFn = Arc::new(move |msg: ZaloInbound| {
                    let media = media_for_archive.clone();
                    Box::pin(async move {
                        let _ = media.ingest_from_message(&msg).await;
                    })
                });

                let agent_seen = self.inner.agent.clone();
                let seen: OaSeenFn = Arc::new(move |account_id, message_id| {
                    let agent = agent_seen.clone();
                    Box::pin(async move { agent.oa_seen(&account_id, &message_id).await })
                });
                let agent_accept = self.inner.agent.clone();
                let accept: OaAcceptFn = Arc::new(move |message: OaHandover| {
                    let agent = agent_accept.clone();
                    Box::pin(async move {
                        agent
                            .accept_oa(
                                &message.account_id,
                                &message.message_id,
                                message.observed,
                                message.inbound,
                            )
                            .await
                    })
                });

                let cfg = ZaloOaChannelConfig {
                    account,
                    credentials,
                    persist_credentials,
                    shared_media_dir: self.inner.config.shared_media_dir.clone(),
                    inbound_media_max_bytes: self.inner.config.inbound_media_max_bytes as usize,
                    oauth_url: None,
                    api_base: None,
                    heard: Some(heard_cb),
                    seen,
                    accept,
                    archive: Some(archive_cb),
                };
                Channel::Oa(Arc::new(ZaloOaChannel::new(cfg)))
            }
            ChannelKind::ZaloPersonal => {
                let bridge_for_getter = Arc::clone(&self.inner.bridge);
                let bridge_getter: BridgeGetterFn = Arc::new(move || bridge_for_getter.client());

                let store_for_loader = self.inner.store.clone();
                let secret_loader: SecretLoaderFn = Arc::new(move |acc_id: String| {
                    let store = store_for_loader.clone();
                    Box::pin(async move { store.secret(&acc_id).await.ok().flatten() })
                });

                let media_for_archive = self.inner.media.clone();
                let archive_cb: ArchiveFn = Arc::new(move |msg: ZaloInbound| {
                    let media = media_for_archive.clone();
                    Box::pin(async move {
                        let _ = media.ingest_from_message(&msg).await;
                    })
                });

                let cfg = ZaloPersonalChannelConfig {
                    account,
                    bridge_getter,
                    secret_loader,
                    rich_text: self.inner.config.rich_text,
                    generation: self.inner.bridge.generation(),
                    heard: Some(heard_cb),
                    observe: Some(observe_cb),
                    archive: Some(archive_cb),
                    echo_wait_s: ECHO_WAIT_S,
                };
                let personal = ZaloPersonalChannel::new(cfg);
                let agent_typing = self.inner.agent.clone();
                let ch_name = personal.name().to_string();
                personal.on_typing(Arc::new(move |conversation_id: String| {
                    agent_typing.typing(&ch_name, &conversation_id);
                }));
                Channel::Personal(Arc::new(personal))
            }
        };

        let ch_name = channel.name().to_string();
        let entry = Arc::new(RunningEntry::new(channel.clone(), digest));
        {
            let mut guard = self.inner.channels.write().unwrap_or_else(|e| e.into_inner());
            guard.insert(account_id.clone(), entry);
        }
        self.announce(&channel);
        info!("Zalo account {} has its channel {}", account_id, ch_name);
    }

    fn announce(&self, channel: &Channel) {
        let account = channel.account();
        let rules = match account.channel {
            ChannelKind::ZaloBot => LUAT_KENH_BOT,
            ChannelKind::ZaloOa => LUAT_KENH_OA,
            ChannelKind::ZaloPersonal => "",
        };
        self.inner.agent.set_channel(
            channel.name(),
            rules,
            &account.disabled_tools,
            channel.capabilities().markdown,
            // QR accounts and OAs stay silent until the administrator gives them a role (L4).
            account.channel != ChannelKind::ZaloBot,
        );
    }

    async fn drop_channel(&self, account_id: &str, unregister: bool) {
        let removed = {
            let mut guard = self.inner.channels.write().unwrap_or_else(|e| e.into_inner());
            guard.remove(account_id)
        };
        let Some(run) = removed else {
            return;
        };
        if unregister {
            self.inner.agent.remove_channel(run.channel.name());
        }
        let was_started = {
            let guard = run.status.lock().unwrap_or_else(|e| e.into_inner());
            guard.started
        };
        // An OA channel that never started may still hold refreshed tokens to store.
        if was_started || matches!(run.channel, Channel::Oa(_)) {
            if tokio::time::timeout(Duration::from_secs(START_TIMEOUT_S), run.channel.stop())
                .await
                .is_err()
            {
                warn!(
                    "Zalo account {} did not stop cleanly (timeout)",
                    account_id
                );
            }
        }
        info!("Zalo account {} lost its channel", account_id);
    }

    async fn start_pending(&self) {
        let _guard = self.inner.start_lock.lock().await;
        let snapshot: Vec<(String, Arc<RunningEntry>)> = {
            let guard = self.inner.channels.read().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .map(|(id, run)| (id.clone(), Arc::clone(run)))
                .collect()
        };

        for (account_id, run) in snapshot {
            let should_skip = {
                let status = run.status.lock().unwrap_or_else(|e| e.into_inner());
                status.started
                    || status
                        .retry_at
                        .is_some_and(|retry_at| Instant::now() < retry_at)
            };
            if should_skip {
                continue;
            }

            let receive = self.receiver(run.channel.name().to_string());
            let started_res = tokio::time::timeout(
                Duration::from_secs(START_TIMEOUT_S),
                run.channel.start(receive),
            )
            .await;

            match started_res {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    let msg: String = err.chars().take(300).collect();
                    {
                        let mut status = run.status.lock().unwrap_or_else(|e| e.into_inner());
                        status.error = Some(msg.clone());
                        status.retry_at =
                            Some(Instant::now() + Duration::from_secs(START_RETRY_S));
                    }
                    warn!("channel {} did not start ({})", run.channel.name(), msg);
                    continue;
                }
                Err(_) => {
                    {
                        let mut status = run.status.lock().unwrap_or_else(|e| e.into_inner());
                        status.error = Some("TimeoutError: start timed out".to_string());
                        status.retry_at =
                            Some(Instant::now() + Duration::from_secs(START_RETRY_S));
                    }
                    warn!("channel {} did not start (TimeoutError)", run.channel.name());
                    continue;
                }
            }

            let still_current = {
                let guard = self.inner.channels.read().unwrap_or_else(|e| e.into_inner());
                guard
                    .get(&account_id)
                    .is_some_and(|current| Arc::ptr_eq(current, &run))
            };
            if !still_current {
                run.channel.stop().await;
                continue;
            }

            {
                let mut status = run.status.lock().unwrap_or_else(|e| e.into_inner());
                status.started = true;
                status.error = None;
            }
            info!("channel {} started", run.channel.name());

            if matches!(run.channel, Channel::Personal(_)) {
                let svc = self.clone();
                let acc_id = account_id.clone();
                self.background(async move {
                    svc.auto_sync_groups(acc_id).await;
                });
            }
        }
    }

    async fn auto_sync_groups(&self, account_id: String) {
        if let Err(err) = self.sync_groups(Some(&account_id)).await {
            debug!(
                "personal account {}: auto group sync skipped ({:?})",
                account_id, err
            );
        }
    }

    fn receiver(&self, name: String) -> ReceiveFn {
        let agent = self.inner.agent.clone();
        Arc::new(move |mut inbound: InboundMessage| {
            let agent = agent.clone();
            let channel_name = name.clone();
            Box::pin(async move {
                inbound.channel = channel_name;
                agent.inbound(inbound).await;
            })
        })
    }

    async fn keep_in_sync(&self) {
        loop {
            self.save_unsaved_oa_tokens().await;
            self.sync().await;
            tokio::time::sleep(Duration::from_secs(SYNC_EVERY_S)).await;
        }
    }

    async fn save_unsaved_oa_tokens(&self) {
        let channels: Vec<Arc<ZaloOaChannel>> = {
            let guard = self.inner.channels.read().unwrap_or_else(|e| e.into_inner());
            guard
                .values()
                .filter_map(|run| run.channel.as_oa().cloned())
                .collect()
        };
        for channel in channels {
            channel.save_unsaved_tokens().await;
        }
    }

    fn soon_sync(&self) {
        let svc = self.clone();
        self.background(async move {
            svc.sync().await;
        });
    }

    fn background<F>(&self, work: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let task = handle.spawn(work);
        let mut guard = self.inner.tasks.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|existing| !existing.is_finished());
        guard.push(task);
    }

    // --- address book and friends ---

    async fn heard(&self, msg: ZaloInbound) {
        let account = {
            let guard = self.inner.accounts.read().unwrap_or_else(|e| e.into_inner());
            guard.get(&channel_name(&msg.account_id)).cloned()
        };
        let keep = match account {
            None => true,
            Some(ref acc) => keeps_chat(acc, &msg.thread_id, msg.is_group),
        };
        if keep {
            if let Err(err) = self
                .inner
                .contacts
                .record(&msg.account_id, &msg.sender_id, &msg.sender_name, Utc::now())
                .await
            {
                warn!(
                    "Zalo account {}: no contact kept ({})",
                    msg.account_id, err
                );
            }
        }
        if msg.is_group {
            self.record_group_history(
                &msg.account_id,
                &msg.thread_id,
                GroupHistoryEntry::from_inbound(&msg),
            )
            .await;

            if !keep && !msg.is_self {
                let report_enabled = self
                    .inner
                    .groups
                    .list(Some(&msg.account_id), true)
                    .await
                    .map(|items| items.iter().any(|g| g.thread_id == msg.thread_id))
                    .unwrap_or(false);
                if report_enabled {
                    let answered = account
                        .as_ref()
                        .is_some_and(|acc| should_respond(acc, &msg).respond);
                    if let Some(observed) =
                        to_observed(&channel_name(&msg.account_id), &msg, answered)
                    {
                        self.inner.agent.observed(observed).await;
                    }
                }
            }

            if self.personal_api(&msg.account_id).is_some() {
                let key = (msg.account_id.clone(), msg.thread_id.clone());
                let inserted = {
                    let mut guard = self
                        .inner
                        .groups_asked
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    guard.insert(key.clone())
                };
                if inserted {
                    let svc = self.clone();
                    self.background(async move {
                        svc.name_group(key.0, key.1).await;
                    });
                }
            }
        }
    }

    async fn name_group(&self, account_id: String, thread_id: String) {
        let Some(api) = self.personal_api(&account_id) else {
            return;
        };
        match self.inner.groups.get(&account_id, &thread_id).await {
            Ok(Some(_)) => return,
            Ok(None) => {}
            Err(err) => {
                self.forget_group_asked(&account_id, &thread_id);
                debug!(
                    "personal account {}: group name lookup failed ({})",
                    account_id, err
                );
                return;
            }
        }
        match api.get_group_info(&thread_id).await {
            Ok(info) => {
                if let Some(name) = group_name(&info, &thread_id) {
                    if let Err(err) = self
                        .inner
                        .groups
                        .set(&account_id, &thread_id, &name, "")
                        .await
                    {
                        self.forget_group_asked(&account_id, &thread_id);
                        debug!(
                            "personal account {}: group name not stored ({})",
                            account_id, err
                        );
                    }
                }
            }
            Err(err) => {
                self.forget_group_asked(&account_id, &thread_id);
                debug!(
                    "personal account {}: group name not found ({})",
                    account_id, err.kind
                );
            }
        }
    }

    fn forget_group_asked(&self, account_id: &str, thread_id: &str) {
        let mut guard = self
            .inner
            .groups_asked
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.remove(&(account_id.to_string(), thread_id.to_string()));
    }

    async fn friend_event(&self, account_id: &str, event: &Map<String, Value>) {
        if self.inner.store.get(account_id).await.ok().flatten().is_none() {
            return;
        }
        let api = self.personal_api(account_id);
        handle_friend_event(
            &self.inner.friend_requests,
            account_id,
            event,
            api.as_ref(),
            Utc::now(),
        )
        .await;
    }

    async fn keep_accepting(&self) {
        loop {
            tokio::time::sleep(Duration::from_secs(SWEEP_EVERY_S)).await;
            let accounts: Vec<AccountConfig> = {
                let guard = self.inner.accounts.read().unwrap_or_else(|e| e.into_inner());
                guard.values().cloned().collect()
            };
            let running: Vec<(AccountConfig, BridgeAccountApi)> = accounts
                .into_iter()
                .filter_map(|account| {
                    let api = self.personal_api(&account.id)?;
                    Some((account, api))
                })
                .collect();
            auto_accept_round(&self.inner.friend_requests, &running, Utc::now()).await;
        }
    }

    // --- the bridge ---

    fn bridge_wanted(&self) -> bool {
        let guard = self.inner.accounts.read().unwrap_or_else(|e| e.into_inner());
        guard
            .values()
            .any(|a| a.enabled && a.channel == ChannelKind::ZaloPersonal)
    }

    pub fn start_install(&self) -> bool {
        let mut guard = self.inner.install.lock().unwrap_or_else(|e| e.into_inner());
        if guard.as_ref().is_some_and(|handle| !handle.is_finished()) {
            return false;
        }
        let bridge = Arc::clone(&self.inner.bridge);
        let handle = tokio::spawn(async move {
            if let Err(err) = bridge.install().await {
                warn!("Zalo bridge install failed: {}", err);
            }
        });
        *guard = Some(handle);
        true
    }

    pub async fn bridge_event(&self, account_id: &str, payload: &Map<String, Value>) {
        let kind = payload.get("type").and_then(Value::as_str);
        match kind {
            Some("message") => {
                let channel = self.personal_channel(account_id);
                let message = payload.get("message").and_then(Value::as_object);
                let (Some(channel), Some(message)) = (channel, message) else {
                    warn!(
                        "a message for personal account {}, which is not running, was dropped",
                        account_id
                    );
                    return;
                };
                let catchup = payload
                    .get("catchup")
                    .map(|v| match v {
                        Value::Bool(b) => *b,
                        Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
                        Value::String(s) => !s.is_empty(),
                        _ => false,
                    })
                    .unwrap_or(false);
                if channel.listening() {
                    if let Some(api) = channel.api() {
                        let parsed =
                            parse_personal_message(account_id, api.own_id(), message, "normal");
                        if parsed.is_group
                            && parsed.is_self
                            && !parsed.thread_id.is_empty()
                            && !parsed.message_id.is_empty()
                        {
                            let entry = GroupHistoryEntry::from_parsed(&parsed);
                            self.record_group_history(account_id, &parsed.thread_id, entry)
                                .await;
                        }
                    }
                }
                channel.handle(message, catchup).await;
            }
            Some("typing") => {
                if let Some(channel) = self.personal_channel(account_id) {
                    channel.handle_typing(payload);
                }
            }
            Some("credential_updated") => {
                let credential = payload.get("credential").and_then(Value::as_object);
                let Some(credential) = credential.filter(|map| !map.is_empty()) else {
                    warn!("credential_updated without a credential for {}", account_id);
                    return;
                };
                if self.inner.store.get(account_id).await.ok().flatten().is_none() {
                    return;
                }
                let Ok(serialized) = serde_json::to_string(credential) else {
                    warn!("failed to serialize credential for {}", account_id);
                    return;
                };
                if let Err(err) = self.inner.store.set_secret(account_id, Some(&serialized)).await {
                    warn!("failed to store credential for {}: {}", account_id, err);
                    return;
                }
                let _ = self.inner.store.set_state(account_id, None).await;
                info!(
                    "the login of personal account {} was stored (sealed)",
                    account_id
                );
                self.sync().await;
            }
            Some("account_state") => {
                let state = payload
                    .get("state")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let ts_ms = parse_ts_ms(payload.get("ts_ms").or_else(|| payload.get("ts")))
                    .unwrap_or_else(|| Utc::now().timestamp_millis());
                let mut summary = Map::new();
                summary.insert("kind".to_string(), json!("account_state"));
                summary.insert("account_id".to_string(), json!(account_id));
                summary.insert("ts_ms".to_string(), json!(ts_ms));
                if let Some(seq) = payload.get("seq") {
                    summary.insert("seq".to_string(), seq.clone());
                }
                summary.insert(
                    "data".to_string(),
                    json!({
                        "state": state,
                        "own_id": payload.get("own_id").cloned().unwrap_or(Value::Null),
                        "reason": payload.get("reason").cloned().unwrap_or(Value::Null),
                    }),
                );
                self.push_recent_event(account_id, Value::Object(summary));
                if LOCKED_OUT.contains(&state) {
                    let _ = self.inner.store.set_state(account_id, Some(state)).await;
                    warn!(
                        "personal account {} is {}: it needs a new QR scan",
                        account_id, state
                    );
                } else if matches!(state, "connected" | "disconnected") {
                    let mut states = self.inner.states.write().unwrap_or_else(|e| e.into_inner());
                    states.insert(account_id.to_string(), state.to_string());
                }
                self.sync().await;
            }
            Some("friend_event") => {
                if let Some(event) = payload.get("event").and_then(Value::as_object) {
                    let ts_ms = parse_ts_ms(
                        event
                            .get("ts_ms")
                            .or_else(|| event.get("ts"))
                            .or_else(|| payload.get("ts_ms")),
                    )
                    .unwrap_or_else(|| Utc::now().timestamp_millis());
                    let mut summary = Map::new();
                    summary.insert("kind".to_string(), json!("friend_event"));
                    summary.insert("account_id".to_string(), json!(account_id));
                    summary.insert("ts_ms".to_string(), json!(ts_ms));
                    if let Some(seq) = payload.get("seq").or_else(|| event.get("seq")) {
                        summary.insert("seq".to_string(), seq.clone());
                    }
                    summary.insert("data".to_string(), Value::Object(event.clone()));
                    self.push_recent_event(account_id, Value::Object(summary));
                    self.friend_event(account_id, event).await;
                }
            }
            Some("realtime_event") => {
                let normalized = normalize_realtime_event(account_id, payload);
                self.push_recent_event(account_id, normalized);
            }
            other => {
                debug!("bridge event {:?} for {} ignored", other, account_id);
            }
        }
    }
}

fn secret_digest(secret: &str) -> String {
    hex::encode(Sha256::digest(secret.as_bytes()))
}

fn value_to_opt_str(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

fn group_history_key(account_id: &str, thread_id: &str) -> String {
    format!("{GROUP_HIST_PREFIX}{account_id}:{thread_id}")
}

fn sanitize_str(s: &str) -> String {
    if s.contains('\0') {
        s.replace('\0', "")
    } else {
        s.to_string()
    }
}

fn sanitize_json_value(value: &Value) -> Value {
    match value {
        Value::String(s) => Value::String(sanitize_str(s)),
        Value::Array(items) => Value::Array(items.iter().map(sanitize_json_value).collect()),
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(sanitize_str(k), sanitize_json_value(v));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn first_non_empty_str(map: &Map<String, Value>, keys: &[&str]) -> String {
    for key in keys {
        let candidate = value_to_opt_str(map.get(*key));
        let trimmed = candidate.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    String::new()
}

fn extract_bridge_text(map: &Map<String, Value>) -> String {
    if let Some(Value::String(s)) = map.get("text") {
        return s.clone();
    }
    match map.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Object(content_map)) => {
            let candidate = content_map
                .get("title")
                .filter(|v| !v.is_null())
                .or_else(|| content_map.get("description"));
            value_to_opt_str(candidate)
        }
        _ => String::new(),
    }
}

fn parse_ts_ms(value: Option<&Value>) -> Option<i64> {
    let raw = match value {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok()))
            .or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                trimmed.parse::<i64>().ok().or_else(|| {
                    trimmed
                        .parse::<f64>()
                        .ok()
                        .filter(|f| f.is_finite())
                        .map(|f| f.trunc() as i64)
                })
            }
        }
        _ => None,
    }?;
    if raw <= 0 {
        return None;
    }
    if raw < 100_000_000_000 {
        Some(raw.saturating_mul(1000))
    } else {
        Some(raw)
    }
}

fn merge_history_entries(
    stored: Vec<GroupHistoryEntry>,
    incoming: Vec<GroupHistoryEntry>,
) -> Vec<GroupHistoryEntry> {
    let mut merged: Vec<GroupHistoryEntry> = Vec::with_capacity(stored.len() + incoming.len());
    for item in stored.into_iter().chain(incoming.into_iter()) {
        if let Some(pos) = merged.iter().position(|existing| existing.matches(&item)) {
            let existing = merged.swap_remove(pos);
            merged.push(existing.merge_with(item));
        } else {
            merged.push(item);
        }
    }
    merged.sort_by(|a, b| {
        a.ts_ms
            .cmp(&b.ts_ms)
            .then_with(|| a.msg_id.cmp(&b.msg_id))
            .then_with(|| a.cli_msg_id.cmp(&b.cli_msg_id))
    });
    if merged.len() > GROUP_HIST_MAX {
        let drain_count = merged.len() - GROUP_HIST_MAX;
        merged.drain(..drain_count);
    }
    merged
}

fn normalize_realtime_event(account_id: &str, payload: &Map<String, Value>) -> Value {
    let mut out = match payload.get("event").and_then(Value::as_object) {
        Some(inner) => inner.clone(),
        None => {
            let mut map = payload.clone();
            map.remove("type");
            map
        }
    };
    if !out.contains_key("seq") {
        if let Some(seq) = payload.get("seq") {
            out.insert("seq".to_string(), seq.clone());
        }
    }
    let kind = first_non_empty_str(&out, &["kind", "event_kind", "event_type"]);
    if kind.is_empty() {
        let fallback = first_non_empty_str(payload, &["kind", "event_kind", "event_type"]);
        out.insert(
            "kind".to_string(),
            Value::String(if fallback.is_empty() {
                "realtime_event".to_string()
            } else {
                fallback
            }),
        );
    }
    let ts_ms = parse_ts_ms(
        out.get("ts_ms")
            .or_else(|| out.get("ts"))
            .or_else(|| payload.get("ts_ms"))
            .or_else(|| payload.get("ts")),
    )
    .unwrap_or_else(|| Utc::now().timestamp_millis());
    out.insert("ts_ms".to_string(), json!(ts_ms));
    out.entry("account_id".to_string())
        .or_insert_with(|| Value::String(account_id.to_string()));
    sanitize_json_value(&Value::Object(out))
}

fn event_kind(event: &Value) -> &str {
    event
        .as_object()
        .and_then(|obj| {
            obj.get("kind")
                .or_else(|| obj.get("event_kind"))
                .or_else(|| obj.get("type"))
                .or_else(|| obj.get("event_name"))
                .and_then(Value::as_str)
        })
        .map(str::trim)
        .unwrap_or("")
}

fn event_ts_ms(event: &Value) -> i64 {
    event
        .as_object()
        .and_then(|obj| {
            parse_ts_ms(
                obj.get("ts_ms")
                    .or_else(|| obj.get("ts"))
                    .or_else(|| obj.get("timestamp")),
            )
        })
        .unwrap_or(0)
}

fn event_seq_key(event: &Value) -> Option<String> {
    let val = event.as_object()?.get("seq")?;
    match val {
        Value::Null => None,
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn event_seq_num(event: &Value) -> i64 {
    let Some(val) = event.as_object().and_then(|obj| obj.get("seq")) else {
        return 0;
    };
    match val {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

fn merge_recent_events(
    bridge_events: Vec<Value>,
    local_events: Vec<Value>,
    kind_filter: Option<&str>,
    limit: usize,
) -> Vec<Value> {
    let mut seen_seq: HashSet<(String, String, i64)> = HashSet::new();
    let mut seen_noseq: HashSet<(String, i64, String)> = HashSet::new();
    let mut merged: Vec<Value> = Vec::with_capacity(bridge_events.len() + local_events.len());

    for event in bridge_events.into_iter().chain(local_events.into_iter()) {
        let ev_kind = event_kind(&event);
        if let Some(expected) = kind_filter {
            if ev_kind != expected {
                continue;
            }
        }
        let ts_ms = event_ts_ms(&event);
        let is_new = if let Some(seq) = event_seq_key(&event) {
            seen_seq.insert((seq, ev_kind.to_string(), ts_ms))
        } else {
            let data_sig = event
                .as_object()
                .and_then(|obj| obj.get("data"))
                .map(|v| v.to_string())
                .unwrap_or_default();
            seen_noseq.insert((ev_kind.to_string(), ts_ms, data_sig))
        };
        if is_new {
            merged.push(event);
        }
    }

    merged.sort_by(|a, b| {
        event_ts_ms(b)
            .cmp(&event_ts_ms(a))
            .then_with(|| event_seq_num(b).cmp(&event_seq_num(a)))
    });
    merged.truncate(limit);
    merged
}
