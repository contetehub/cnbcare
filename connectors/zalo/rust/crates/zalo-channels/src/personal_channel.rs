//! One personal Zalo account as a channel of the agent, through the Bun `zca-js` bridge.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde_json::{Map, Value};
use tokio::task::JoinHandle;
use zalo_bridge_api::{
    parse_personal_message, quote_from, receipt_params, BridgeAccountApi, BridgeStyleSpan,
    ParsedPersonalInbound, ThreadKind, ZaloBridgeError,
};
use zalo_domain::{
    keeps_chat, should_respond, to_inbound, to_observed, to_zalo_reaction, AccountConfig,
    ChannelCapabilities, ChannelSendError, OutboundMessage, ZaloInbound, PROACTIVE, THREAD_GROUP,
};
use zalo_format::{dinh_dang_neu_bat, lam_sach_theo_cau_hinh};

use crate::{
    channel_name, ArchiveFn, BridgeGetterFn, HeardFn, ObserveFn, ReceiveFn, SecretLoaderFn,
    TypingNotifyFn,
};

/// Maximum characters per personal Zalo message.
pub const MAX_TEXT_CHARS: usize = 2000;

/// Delay (seconds) before treating a self-sent message as written by the owner rather than an
/// echo of an agent reply.
pub const ECHO_WAIT_S: f64 = 3.0;

/// Maximum number of recently sent `(msg_id, "thread_id|text")` entries remembered for echo
/// suppression.
pub const SENT_REMEMBERED: usize = 400;

/// Metadata key carrying the JSON-serialized `zca-js` group reply quote.
pub const QUOTE: &str = "quote";

const SEEN_IDS_MAX: usize = 1500;

/// Construction parameters for [`ZaloPersonalChannel`].
pub struct ZaloPersonalChannelConfig {
    pub account: AccountConfig,
    pub bridge_getter: BridgeGetterFn,
    pub secret_loader: SecretLoaderFn,
    pub rich_text: bool,
    pub generation: u64,
    pub heard: Option<HeardFn>,
    pub observe: Option<ObserveFn>,
    pub archive: Option<ArchiveFn>,
    pub echo_wait_s: f64,
}

impl ZaloPersonalChannelConfig {
    pub fn new(
        account: AccountConfig,
        bridge_getter: BridgeGetterFn,
        secret_loader: SecretLoaderFn,
        rich_text: bool,
        generation: u64,
    ) -> Self {
        Self {
            account,
            bridge_getter,
            secret_loader,
            rich_text,
            generation,
            heard: None,
            observe: None,
            archive: None,
            echo_wait_s: ECHO_WAIT_S,
        }
    }
}

struct PersonalInner {
    name: String,
    account: RwLock<AccountConfig>,
    capabilities: ChannelCapabilities,
    generation: u64,
    listening: AtomicBool,
    bridge_getter: BridgeGetterFn,
    secret_loader: SecretLoaderFn,
    rich_text: bool,
    heard: Option<HeardFn>,
    observe: Option<ObserveFn>,
    archive: Option<ArchiveFn>,
    echo_wait_s: f64,
    seen_ids: Mutex<VecDeque<String>>,
    sent: Mutex<VecDeque<(String, String)>>,
    api: RwLock<Option<BridgeAccountApi>>,
    receive: RwLock<Option<ReceiveFn>>,
    typing_notify: RwLock<Option<TypingNotifyFn>>,
    next_courtesy_id: AtomicU64,
    courtesies: Mutex<HashMap<u64, JoinHandle<()>>>,
    own_name: RwLock<String>,
    peer_names: Mutex<HashMap<String, String>>,
}

struct CourtesyCleanup {
    inner: Arc<PersonalInner>,
    id: u64,
}

impl Drop for CourtesyCleanup {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.inner.courtesies.lock() {
            guard.remove(&self.id);
        }
    }
}

/// Thread-safe personal Zalo channel talking to the Bun `zca-js` bridge.
pub struct ZaloPersonalChannel {
    inner: Arc<PersonalInner>,
}

impl fmt::Debug for ZaloPersonalChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ZaloPersonalChannel")
            .field("name", &self.inner.name)
            .field("generation", &self.inner.generation)
            .field("listening", &self.listening())
            .field("own_id", &self.own_id())
            .finish()
    }
}

impl ZaloPersonalChannel {
    pub fn new(config: ZaloPersonalChannelConfig) -> Self {
        let name = channel_name(&config.account.id);
        let capabilities = ChannelCapabilities {
            max_text_chars: Some(MAX_TEXT_CHARS),
            markdown: config.rich_text,
            streaming: false,
        };
        let inner = PersonalInner {
            name,
            account: RwLock::new(config.account),
            capabilities,
            generation: config.generation,
            listening: AtomicBool::new(false),
            bridge_getter: config.bridge_getter,
            secret_loader: config.secret_loader,
            rich_text: config.rich_text,
            heard: config.heard,
            observe: config.observe,
            archive: config.archive,
            echo_wait_s: config.echo_wait_s,
            seen_ids: Mutex::new(VecDeque::with_capacity(SEEN_IDS_MAX)),
            sent: Mutex::new(VecDeque::with_capacity(SENT_REMEMBERED)),
            api: RwLock::new(None),
            receive: RwLock::new(None),
            typing_notify: RwLock::new(None),
            next_courtesy_id: AtomicU64::new(1),
            courtesies: Mutex::new(HashMap::new()),
            own_name: RwLock::new(String::new()),
            peer_names: Mutex::new(HashMap::new()),
        };
        Self {
            inner: Arc::new(inner),
        }
    }

    pub fn name(&self) -> &str {
        &self.inner.name
    }

    pub fn account(&self) -> AccountConfig {
        self.inner.account.read().unwrap().clone()
    }

    /// Hot-updates the account settings without restarting the channel.
    pub fn set_account(&self, account: AccountConfig) {
        *self.inner.account.write().unwrap() = account;
    }

    pub fn capabilities(&self) -> ChannelCapabilities {
        self.inner.capabilities
    }

    pub fn listening(&self) -> bool {
        self.inner.listening.load(Ordering::Acquire)
    }

    pub fn api(&self) -> Option<BridgeAccountApi> {
        self.inner.api.read().unwrap().clone()
    }

    pub fn own_id(&self) -> String {
        self.inner
            .api
            .read()
            .unwrap()
            .as_ref()
            .map(|api| api.own_id().to_string())
            .unwrap_or_default()
    }

    pub fn generation(&self) -> u64 {
        self.inner.generation
    }

    /// Registers a callback notified when a 1:1 counterpart is typing.
    pub fn on_typing(&self, notify: TypingNotifyFn) {
        *self.inner.typing_notify.write().unwrap() = Some(notify);
    }

    /// Attaches to an existing connected session on the bridge, or logs in using the stored
    /// credential when not yet connected.
    pub async fn start(&self, receive: ReceiveFn) -> Result<(), String> {
        let client = (self.inner.bridge_getter)().ok_or_else(|| {
            "the Zalo bridge is not running (install it, or wait for it to start)".to_string()
        })?;
        let account_id = self.account().id;
        let state = client
            .get_state(&account_id)
            .await
            .map_err(|err| err.to_string())?;

        let own_id = if state.state == "connected" && !state.own_id.is_empty() {
            state.own_id
        } else {
            let stored = (self.inner.secret_loader)(account_id.clone())
                .await
                .ok_or_else(|| "not logged in: scan the QR code of this account".to_string())?;
            let cred: Value = serde_json::from_str(&stored)
                .map_err(|err| format!("invalid stored credential JSON: {err}"))?;
            client
                .start_account(&account_id, &cred)
                .await
                .map_err(|err| err.to_string())?
        };

        let api = client.account(&account_id, &own_id);
        if !own_id.is_empty() {
            match api.get_user_info(&own_id).await {
                Ok(info) => {
                    if let Some(name) = extract_user_display_name(&info, &own_id) {
                        *self.inner.own_name.write().unwrap() = name;
                    }
                }
                Err(err) => {
                    tracing::debug!(
                        "personal account {}: failed to fetch own display name ({})",
                        account_id,
                        err.kind
                    );
                }
            }
        }
        *self.inner.api.write().unwrap() = Some(api);
        *self.inner.receive.write().unwrap() = Some(receive);
        self.inner.listening.store(true, Ordering::Release);
        Ok(())
    }

    /// Stops listening, clears the bridge API handle, aborts running courtesy tasks, and tells
    /// the bridge to stop the account listener.
    pub async fn stop(&self) {
        self.inner.listening.store(false, Ordering::Release);
        *self.inner.api.write().unwrap() = None;
        *self.inner.receive.write().unwrap() = None;
        self.inner.own_name.write().unwrap().clear();
        self.inner.peer_names.lock().unwrap().clear();

        let tasks: Vec<JoinHandle<()>> = {
            let mut guard = self.inner.courtesies.lock().unwrap();
            guard.drain().map(|(_, handle)| handle).collect()
        };
        for handle in tasks {
            handle.abort();
        }

        if let Some(client) = (self.inner.bridge_getter)() {
            let account_id = self.account().id;
            if let Err(err) = client.stop_account(&account_id).await {
                tracing::info!(
                    "personal account {}: stop refused ({})",
                    account_id,
                    err.kind
                );
            }
        }
    }

    /// Processes a bridge `typing` event; only 1:1 chats from someone other than `own_id` notify.
    pub fn handle_typing(&self, event: &Map<String, Value>) {
        if !self.listening() {
            return;
        }
        if event.get("is_group") != Some(&Value::Bool(false)) {
            return;
        }
        let Some(notify) = self.inner.typing_notify.read().unwrap().clone() else {
            return;
        };
        let Some(thread_id) = event.get("thread_id").and_then(Value::as_str) else {
            return;
        };
        if !thread_id.is_empty() && thread_id != self.own_id() {
            notify(thread_id.to_string());
        }
    }

    /// Processes one `message` event from the bridge.
    pub async fn handle(&self, message: &Map<String, Value>, catchup: bool) {
        if !self.listening() {
            return;
        }
        let Some(receive) = self.inner.receive.read().unwrap().clone() else {
            return;
        };
        let Some(api) = self.inner.api.read().unwrap().clone() else {
            return;
        };

        let account = self.account();
        let parsed = parse_personal_message(&account.id, api.own_id(), message, "normal");
        let mut msg = parsed_personal_to_inbound(parsed);

        if msg.thread_id.is_empty() || msg.sender_id.is_empty() || msg.message_id.is_empty() {
            tracing::warn!(
                "personal account {}: a message without ids was dropped",
                account.id
            );
            return;
        }

        let dedup_key = format!("{}:{}", msg.thread_id, msg.message_id);
        {
            let mut seen = self.inner.seen_ids.lock().unwrap();
            if seen.iter().any(|existing| existing == &dedup_key) {
                return;
            }
            if seen.len() >= SEEN_IDS_MAX {
                seen.pop_front();
            }
            seen.push_back(dedup_key);
        }

        let own_name_empty = self.inner.own_name.read().unwrap().is_empty();
        if own_name_empty && !api.own_id().is_empty() {
            match api.get_user_info(api.own_id()).await {
                Ok(info) => {
                    if let Some(name) = extract_user_display_name(&info, api.own_id()) {
                        *self.inner.own_name.write().unwrap() = name;
                    }
                }
                Err(err) => {
                    tracing::debug!(
                        "personal account {}: failed to fetch own display name ({})",
                        account.id,
                        err.kind
                    );
                }
            }
        }

        if !msg.is_self
            && (msg.sender_name.trim().is_empty() || msg.sender_name.trim() == "Người dùng")
        {
            let cached = self
                .inner
                .peer_names
                .lock()
                .unwrap()
                .get(&msg.sender_id)
                .cloned();
            if let Some(name) = cached {
                msg.sender_name = name;
            } else {
                match api.get_user_info(&msg.sender_id).await {
                    Ok(info) => {
                        if let Some(name) = extract_user_display_name(&info, &msg.sender_id) {
                            let mut peer_names = self.inner.peer_names.lock().unwrap();
                            if peer_names.len() >= 500 {
                                peer_names.clear();
                            }
                            peer_names.insert(msg.sender_id.clone(), name.clone());
                            msg.sender_name = name;
                        }
                    }
                    Err(err) => {
                        tracing::debug!(
                            "personal account {}: failed to fetch sender display name for {} ({})",
                            account.id,
                            msg.sender_id,
                            err.kind
                        );
                    }
                }
            }
        }

        if self.inner.archive.is_some() && keeps_chat(&account, &msg.thread_id, msg.is_group) {
            let inner = Arc::clone(&self.inner);
            let archive_msg = msg.clone();
            spawn_courtesy(&self.inner, async move {
                archive_media(inner, archive_msg).await;
            });
        }

        if catchup {
            if !msg.is_self {
                if let Some(ref heard) = self.inner.heard {
                    heard(msg.clone()).await;
                }
                tell_inner(&self.inner, &msg, false).await;
            }
            return;
        }

        if msg.is_self {
            let inner = Arc::clone(&self.inner);
            let own_msg = msg.clone();
            spawn_courtesy(&self.inner, async move {
                owner_wrote(inner, own_msg).await;
            });
        } else {
            let inner = Arc::clone(&self.inner);
            let delivered_api = api.clone();
            let delivered_msg = msg.clone();
            spawn_courtesy(&self.inner, async move {
                send_delivered(inner, delivered_api, delivered_msg).await;
            });
            if let Some(ref heard) = self.inner.heard {
                heard(msg.clone()).await;
            }
        }

        let account = self.account();
        let decision = should_respond(&account, &msg);
        if !msg.is_self {
            tell_inner(&self.inner, &msg, decision.respond).await;
        }
        if !decision.respond {
            tracing::debug!(
                "personal account {}: not answered ({})",
                account.id,
                decision.reason
            );
            return;
        }

        let mut extra_map = HashMap::new();
        if let Some(q) = quote_from(&msg.raw, msg.is_group) {
            if let Ok(serialized) = serde_json::to_string(&q) {
                extra_map.insert(QUOTE.to_string(), serialized);
            }
        }
        let own_name = self.inner.own_name.read().unwrap().clone();
        if !own_name.is_empty() {
            extra_map.insert("account_owner_name".to_string(), own_name);
        }
        let extra = if extra_map.is_empty() {
            None
        } else {
            Some(&extra_map)
        };
        let keeps = keeps_chat(&account, &msg.thread_id, msg.is_group);
        receive(to_inbound(&msg, extra, keeps)).await;

        let inner_seen = Arc::clone(&self.inner);
        let seen_api = api.clone();
        let seen_msg = msg.clone();
        spawn_courtesy(&self.inner, async move {
            send_seen(inner_seen, seen_api, seen_msg).await;
        });

        if account.auto_react_enabled {
            let inner_react = Arc::clone(&self.inner);
            spawn_courtesy(&self.inner, async move {
                send_react(inner_react, api, msg).await;
            });
        }
    }

    /// Sanitizes an outgoing reply respecting the channel's `rich_text` setting; returns `None`
    /// if blocked by prompt-leak guardrails.
    pub fn prepare(&self, text: &str) -> Option<String> {
        let cleaned = lam_sach_theo_cau_hinh(text, self.inner.rich_text);
        if cleaned.chan {
            tracing::error!(
                "personal account {}: a reply that leaks the system prompt was not sent",
                self.account().id
            );
            return None;
        }
        Some(cleaned.text)
    }

    /// Sends one outbound text message, applying Zalo rich-text spans and group quote when
    /// enabled, and falling back to plain text if Zalo rejects styles or quote.
    pub async fn send(&self, message: &OutboundMessage) -> Result<(), ChannelSendError> {
        let api = self
            .inner
            .api
            .read()
            .unwrap()
            .clone()
            .ok_or_else(|| ChannelSendError::retryable("the account is not running", None))?;

        let kind = if message.metadata.get("thread_type").map(String::as_str) == Some(THREAD_GROUP)
        {
            ThreadKind::Group
        } else {
            ThreadKind::User
        };

        let formatted = dinh_dang_neu_bat(&message.text, self.inner.rich_text);
        let styles: Vec<BridgeStyleSpan> = formatted
            .styles
            .iter()
            .map(|s| BridgeStyleSpan {
                start: s.start,
                len: s.length,
                st: s.style.clone(),
            })
            .collect();

        let is_first_group_part = kind == ThreadKind::Group && message.part == 1;
        let force_tag_all = is_first_group_part
            && matches!(
                message
                    .metadata
                    .get("tag_all")
                    .map(|s| s.to_ascii_lowercase())
                    .as_deref(),
                Some("1" | "true")
            );
        let (final_text, final_styles, mentions) =
            apply_group_tag_all(formatted.text, styles, is_first_group_part, force_tag_all);

        // Only the first part quotes: the quote identifies which message the whole reply answers.
        let quote = if is_first_group_part {
            parse_quote(&message.metadata)
        } else {
            None
        };
        let proactive = message.metadata.get(PROACTIVE).map(String::as_str) == Some("1");

        match api
            .send_message(
                &final_text,
                &message.conversation_id,
                kind,
                &final_styles,
                quote.as_ref(),
                &[],
                &mentions,
                proactive,
            )
            .await
        {
            Ok(answer) => {
                remember_sent(
                    &self.inner,
                    &answer,
                    &message.conversation_id,
                    &final_text,
                );
                Ok(())
            }
            Err(err) => {
                if err.kind == "zalo_rejected" && (!final_styles.is_empty() || quote.is_some()) {
                    tracing::warn!(
                        "personal account {}: styles or quote refused (code {:?}); sent plain",
                        self.account().id,
                        err.code
                    );
                    let answer = api
                        .send_message(
                            &final_text,
                            &message.conversation_id,
                            kind,
                            &[],
                            None,
                            &[],
                            &mentions,
                            proactive,
                        )
                        .await
                        .map_err(|plain_err| bridge_send_error(&plain_err))?;
                    remember_sent(
                        &self.inner,
                        &answer,
                        &message.conversation_id,
                        &final_text,
                    );
                    return Ok(());
                }
                Err(bridge_send_error(&err))
            }
        }
    }

    /// Sends one message carrying attachments (and optional sanitized/formatted caption text).
    pub async fn send_attachments(
        &self,
        conversation_id: &str,
        text: &str,
        attachments: &[Value],
        is_group: bool,
        proactive: bool,
        tag_all: bool,
    ) -> Result<Map<String, Value>, ChannelSendError> {
        let api = self
            .inner
            .api
            .read()
            .unwrap()
            .clone()
            .ok_or_else(|| ChannelSendError::retryable("the account is not running", None))?;

        let kind = if is_group {
            ThreadKind::Group
        } else {
            ThreadKind::User
        };

        let (final_text, styles) = if !text.trim().is_empty() {
            let cleaned = lam_sach_theo_cau_hinh(text, self.inner.rich_text);
            if cleaned.chan {
                tracing::error!(
                    "personal account {}: a reply that leaks the system prompt was not sent",
                    self.account().id
                );
                return Err(ChannelSendError::permanent("the channel refused the reply"));
            }
            let formatted = dinh_dang_neu_bat(&cleaned.text, self.inner.rich_text);
            let spans: Vec<BridgeStyleSpan> = formatted
                .styles
                .iter()
                .map(|s| BridgeStyleSpan {
                    start: s.start,
                    len: s.length,
                    st: s.style.clone(),
                })
                .collect();
            (formatted.text, spans)
        } else {
            (String::new(), Vec::new())
        };

        let (final_text, styles, mentions) = if is_group && (tag_all || !final_text.is_empty()) {
            apply_group_tag_all(final_text, styles, is_group, tag_all)
        } else {
            (final_text, styles, Vec::new())
        };

        let answer = api
            .send_message(
                &final_text,
                conversation_id,
                kind,
                &styles,
                None,
                attachments,
                &mentions,
                proactive,
            )
            .await
            .map_err(|err| bridge_send_error(&err))?;
        remember_sent(&self.inner, &answer, conversation_id, &final_text);
        Ok(answer)
    }

    /// Sends a typing indicator event when the channel is running and typing indicators are
    /// enabled on the account.
    pub async fn typing(
        &self,
        conversation_id: &str,
        metadata: &HashMap<String, String>,
    ) -> Result<(), String> {
        let api = self.inner.api.read().unwrap().clone();
        if let Some(api) = api {
            if self.account().typing_indicator_enabled {
                let kind = if metadata.get("thread_type").map(String::as_str) == Some(THREAD_GROUP)
                {
                    ThreadKind::Group
                } else {
                    ThreadKind::User
                };
                api.send_typing_event(conversation_id, kind)
                    .await
                    .map_err(|err| err.to_string())?;
            }
        }
        Ok(())
    }
}

fn apply_group_tag_all(
    text: String,
    mut styles: Vec<BridgeStyleSpan>,
    enable_on_this_part: bool,
    force_tag_all: bool,
) -> (String, Vec<BridgeStyleSpan>, Vec<Value>) {
    if !enable_on_this_part {
        return (text, styles, Vec::new());
    }
    let starts_with_all = text == "@All"
        || text == "@all"
        || text.starts_with("@All ")
        || text.starts_with("@all ")
        || text.starts_with("@All\n")
        || text.starts_with("@all\n");
    if starts_with_all {
        let normalized = format!("@All{}", &text[4..]);
        return (
            normalized,
            styles,
            vec![serde_json::json!({ "pos": 0, "uid": "-1", "len": 4 })],
        );
    }
    if force_tag_all {
        if text.trim().is_empty() {
            return (
                "@All".to_string(),
                Vec::new(),
                vec![serde_json::json!({ "pos": 0, "uid": "-1", "len": 4 })],
            );
        }
        let final_text = format!("@All {text}");
        for s in &mut styles {
            s.start += 5;
        }
        return (
            final_text,
            styles,
            vec![serde_json::json!({ "pos": 0, "uid": "-1", "len": 4 })],
        );
    }
    (text, styles, Vec::new())
}

fn spawn_courtesy<F>(inner: &Arc<PersonalInner>, work: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    let id = inner.next_courtesy_id.fetch_add(1, Ordering::Relaxed);
    let cleanup = CourtesyCleanup {
        inner: Arc::clone(inner),
        id,
    };
    let handle = tokio::spawn(async move {
        let _guard = cleanup;
        work.await;
    });
    let mut guard = inner.courtesies.lock().unwrap();
    guard.retain(|_, existing| !existing.is_finished());
    guard.insert(id, handle);
}

async fn tell_inner(inner: &PersonalInner, msg: &ZaloInbound, answered: bool) {
    let Some(ref observe) = inner.observe else {
        return;
    };
    let account = inner.account.read().unwrap().clone();
    if !keeps_chat(&account, &msg.thread_id, msg.is_group) {
        return;
    }
    if let Some(observed) = to_observed(&inner.name, msg, answered) {
        observe(observed).await;
    }
}

async fn owner_wrote(inner: Arc<PersonalInner>, msg: ZaloInbound) {
    if inner.observe.is_none() {
        return;
    }
    let wait_s = inner.echo_wait_s.max(0.0);
    if wait_s > 0.0 {
        tokio::time::sleep(Duration::from_secs_f64(wait_s)).await;
    }
    if is_echo(&inner, &msg) {
        return;
    }
    tell_inner(&inner, &msg, false).await;
}

async fn archive_media(inner: Arc<PersonalInner>, msg: ZaloInbound) {
    if let Some(ref archive) = inner.archive {
        archive(msg).await;
    }
}

async fn send_delivered(inner: Arc<PersonalInner>, api: BridgeAccountApi, msg: ZaloInbound) {
    let Some(params) = receipt_params(&msg.raw) else {
        return;
    };
    if let Err(err) = api
        .send_delivered_event(&[params], thread_kind_of(&msg))
        .await
    {
        let account_id = inner.account.read().unwrap().id.clone();
        tracing::debug!(
            "personal account {}: delivered receipt failed ({})",
            account_id,
            err.kind
        );
    }
}

async fn send_seen(inner: Arc<PersonalInner>, api: BridgeAccountApi, msg: ZaloInbound) {
    let Some(params) = receipt_params(&msg.raw) else {
        return;
    };
    if let Err(err) = api.send_seen_event(&[params], thread_kind_of(&msg)).await {
        let account_id = inner.account.read().unwrap().id.clone();
        tracing::debug!(
            "personal account {}: seen receipt failed ({})",
            account_id,
            err.kind
        );
    }
}

async fn send_react(inner: Arc<PersonalInner>, api: BridgeAccountApi, msg: ZaloInbound) {
    let msg_id = value_to_string_or_empty(msg.raw.get("msgId"));
    if msg_id.is_empty() {
        return;
    }
    let cli_msg_id = {
        let candidate = value_to_string_or_empty(msg.raw.get("cliMsgId"));
        if candidate.is_empty() {
            msg_id.clone()
        } else {
            candidate
        }
    };
    let account = inner.account.read().unwrap().clone();
    let icon = to_zalo_reaction(&account.auto_react_icon);
    if let Err(err) = api
        .add_reaction(
            icon,
            &msg_id,
            &cli_msg_id,
            &msg.thread_id,
            thread_kind_of(&msg),
        )
        .await
    {
        tracing::debug!(
            "personal account {}: auto-react failed ({})",
            account.id,
            err.kind
        );
    }
}

fn parsed_personal_to_inbound(parsed: ParsedPersonalInbound) -> ZaloInbound {
    ZaloInbound {
        account_id: parsed.account_id,
        thread_id: parsed.thread_id,
        is_group: parsed.is_group,
        sender_id: parsed.sender_id,
        sender_name: parsed.sender_name,
        message_id: parsed.message_id,
        text: parsed.text,
        image_urls: parsed.image_urls,
        mentions_me: parsed.mentions_me,
        is_self: parsed.is_self,
        raw: parsed.raw,
    }
}

fn sent_key(thread_id: &str, text: &str) -> String {
    format!("{}|{}", thread_id, text.trim())
}

fn is_echo(inner: &PersonalInner, msg: &ZaloInbound) -> bool {
    let key = sent_key(&msg.thread_id, &msg.text);
    let sent = inner.sent.lock().unwrap();
    sent.iter().any(|(sent_id, sent_key)| {
        (!sent_id.is_empty() && sent_id == &msg.message_id) || sent_key == &key
    })
}

fn remember_sent(inner: &PersonalInner, answer: &Map<String, Value>, thread_id: &str, text: &str) {
    let msg_id = value_to_string_or_empty(answer.get("msg_id"));
    let key = sent_key(thread_id, text);
    let mut sent = inner.sent.lock().unwrap();
    if sent.len() >= SENT_REMEMBERED {
        sent.pop_front();
    }
    sent.push_back((msg_id, key));
}

fn thread_kind_of(msg: &ZaloInbound) -> ThreadKind {
    if msg.is_group {
        ThreadKind::Group
    } else {
        ThreadKind::User
    }
}

fn parse_quote(metadata: &HashMap<String, String>) -> Option<Value> {
    let raw = metadata.get(QUOTE).filter(|s| !s.is_empty())?;
    let parsed: Value = serde_json::from_str(raw).ok()?;
    if parsed.is_object() {
        Some(parsed)
    } else {
        None
    }
}

fn is_retryable_bridge_kind(kind: &str) -> bool {
    matches!(kind, "transport" | "rate_limited" | "not_running")
}

fn bridge_send_error(err: &ZaloBridgeError) -> ChannelSendError {
    ChannelSendError::new(err.to_string(), is_retryable_bridge_kind(&err.kind), None)
}

fn extract_user_display_name(info: &Map<String, Value>, uid: &str) -> Option<String> {
    let pick_name = |obj: &Map<String, Value>| -> Option<String> {
        for key in ["displayName", "zaloName"] {
            if let Some(name) = obj.get(key).and_then(Value::as_str) {
                let trimmed = name.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
        None
    };

    if let Some(profiles) = info.get("changed_profiles").and_then(Value::as_object) {
        let matched = if !uid.is_empty() {
            let prefix = format!("{uid}_");
            profiles
                .get(uid)
                .or_else(|| {
                    profiles
                        .iter()
                        .find(|(k, _)| k.starts_with(&prefix))
                        .map(|(_, v)| v)
                })
                .or_else(|| profiles.values().next())
        } else {
            profiles.values().next()
        };
        if let Some(name) = matched.and_then(Value::as_object).and_then(pick_name) {
            return Some(name);
        }
    }

    pick_name(info)
}

fn value_to_string_or_empty(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(other) => other.to_string(),
    }
}
