//! Runtime service coordinating Zalo Bot & Personal channels, Bun bridge supervisor,
//! contact/group/friend stores, and local media archive.
//!
//! Ported from `connectors/zalo/src/zalo_connector/service.py`.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::{Duration, Instant};

use chrono::Utc;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};
use zalo_bridge_api::{BridgeAccountApi, BridgeSupervisor, ZaloBridgeError};
use zalo_channels::{
    channel_name, ArchiveFn, BridgeGetterFn, Channel, HeardFn, ObserveFn, ReceiveFn,
    SecretLoaderFn, ZaloBotChannel, ZaloBotChannelConfig, ZaloPersonalChannel,
    ZaloPersonalChannelConfig, DEFAULT_BACKOFF_S, ECHO_WAIT_S,
};
use zalo_crypto_store::{Config, Seal, Store};
use zalo_domain::{keeps_chat, AccountConfig, ChannelKind, GroupOut, InboundMessage, ZaloInbound};
use zalo_persistence::{
    auto_accept_round, group_name, handle_friend_event, AccountStore, AgentClient, ContactBook,
    FriendRequests, GroupNames, MediaArchive, SWEEP_EVERY_S,
};

pub const SYNC_EVERY_S: u64 = 15;
pub const START_TIMEOUT_S: u64 = 30;
pub const START_RETRY_S: u64 = 30;
pub const HOOK_PREFIX: &str = "/v1/hooks/zalo";
pub const LOCKED_OUT: &[&str] = &["logged_out", "session_dead", "blocked"];

pub const LUAT_KENH_BOT: &str = "Bạn đang trả lời qua TÀI KHOẢN BOT của Zalo. Kênh này chỉ hiện chữ thường (không in đậm, không tiêu đề) và mỗi tin tối đa 2000 ký tự. Kênh này KHÔNG gửi được file, tài liệu, ảnh tự tạo, video, không thả được cảm xúc, không tag được ai trong nhóm và không xem được thành viên nhóm - đó là giới hạn của nền tảng Zalo, KHÔNG phải bạn bị lỗi. Ai nhờ mấy việc đó thì nói thẳng là tài khoản bot không làm được.";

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
    tasks: Mutex<Vec<JoinHandle<()>>>,
    jobs: Mutex<Vec<JoinHandle<()>>>,
    install: Mutex<Option<JoinHandle<()>>>,
    groups_asked: Mutex<HashSet<(String, String)>>,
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

        let store = AccountStore::new(raw_store.clone(), seal);
        let contacts = ContactBook::new(raw_store.clone());
        let groups = GroupNames::new(raw_store.clone());
        let friend_requests = FriendRequests::new(raw_store.clone());
        let media = MediaArchive::new(raw_store, config.data_dir.join("media"))?;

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
            tasks: Mutex::new(Vec::new()),
            jobs: Mutex::new(Vec::new()),
            install: Mutex::new(None),
            groups_asked: Mutex::new(HashSet::new()),
        });

        let _ = weak_holder.set(Arc::downgrade(&inner));
        Ok(Self { inner })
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
                let wanted = self.wanted(account).await;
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
                if let Some((secret, digest)) = self.wanted(Some(account)).await {
                    self.create_channel(account.clone(), secret, digest);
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

    pub fn personal_api(&self, account_id: &str) -> Option<BridgeAccountApi> {
        self.personal_channel(account_id).and_then(|ch| ch.api())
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

    async fn wanted(&self, account: Option<&AccountConfig>) -> Option<(String, String)> {
        let account = account?;
        if !account.enabled || account.channel == ChannelKind::ZaloOa {
            return None;
        }
        if account.channel == ChannelKind::ZaloPersonal {
            let locked = {
                let guard = self.inner.states.read().unwrap_or_else(|e| e.into_inner());
                is_locked_out(guard.get(&account.id).map(String::as_str))
            };
            if self.inner.bridge.client().is_none() || locked {
                return None;
            }
        }
        let secret = self.inner.store.secret(&account.id).await.ok().flatten()?;
        let digest = if account.channel == ChannelKind::ZaloPersonal {
            format!("{}:{}", self.inner.bridge.generation(), secret_digest(&secret))
        } else {
            secret_digest(&secret)
        };
        Some((secret, digest))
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

        let channel = if account.channel == ChannelKind::ZaloBot {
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
        } else {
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
        let rules = if account.channel == ChannelKind::ZaloBot {
            LUAT_KENH_BOT
        } else {
            ""
        };
        self.inner.agent.set_channel(
            channel.name(),
            rules,
            &account.disabled_tools,
            channel.capabilities().markdown,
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
        if was_started {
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
            self.sync().await;
            tokio::time::sleep(Duration::from_secs(SYNC_EVERY_S)).await;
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
        if msg.is_group && self.personal_api(&msg.account_id).is_some() {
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
                    self.friend_event(account_id, event).await;
                }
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
