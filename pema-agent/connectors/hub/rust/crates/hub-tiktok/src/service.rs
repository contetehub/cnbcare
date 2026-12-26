use hub_proto::{
    decode_base64, ConnectorKind, Direction, HubError, HubProvider, HubResult, OutboxRecord,
    PemaHubConversation, PemaHubMessage, PemaHubPending, PemaHubThread, Photo, PhotoQuery,
    PushPhotoReq, PushPhotoResp,
};
use hub_store::{AttemptOutcome, AttemptStart, HubStore, ProviderConfig, StoredAccount, WindowStats};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::client::{ApiCallError, TikTokClient};
use crate::normalize::{
    detect_allowed_image_mime, for_browser, merge_thread, normalize_conversation,
    normalize_message, photo_ref_hash, sanitize_image_filename, snippet_of, validate_id,
    validate_text,
};
use crate::webhook;
use crate::window::{
    self, TIKTOK_WINDOW_HOURS, TIKTOK_WINDOW_MAX_MESSAGES, TOKEN_REFRESH_MARGIN_MS,
};

const SYNC_CONVERSATION_TYPES: [&str; 2] = ["SINGLE", "STRANGER"];
const MAX_SYNC_PAGES_PER_TYPE: usize = 3;
const MAX_PHOTO_INDEX: usize = 30;
const PHOTO_LOOKUP_LIMIT: i64 = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TikTokSendOutcome {
    pub platform_message_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TikTokCommentReplyReq {
    pub account_key: String,
    pub thread_id: String,
    pub comment_id: String,
    pub text: String,
    pub request_id: Option<String>,
}

#[derive(Clone)]
pub struct TikTokService {
    store: HubStore,
    client: TikTokClient,
}

impl TikTokService {
    pub fn new(store: HubStore) -> anyhow::Result<Self> {
        let client = TikTokClient::new()?;
        Ok(Self { store, client })
    }

    pub fn check_account_ready(&self, account: &StoredAccount) -> HubResult<()> {
        window::check_account_ready(account)
    }

    pub async fn check_window(&self, account_key: &str, thread_id: &str) -> HubResult<WindowStats> {
        validate_id(account_key, "account_key")?;
        validate_id(thread_id, "thread_id")?;
        let stats = self.store.window_stats(account_key, thread_id).await?;
        window::validate_window(stats, hub_proto::now_ms())
    }

    async fn tiktok_config(&self) -> HubResult<Option<ProviderConfig>> {
        let configs = self.store.list_configs().await?;
        Ok(configs
            .into_iter()
            .find(|cfg| cfg.provider == HubProvider::Tiktok))
    }

    async fn ensure_active_account(&self, account: &StoredAccount) -> HubResult<StoredAccount> {
        self.check_account_ready(account)?;

        let now_ms = hub_proto::now_ms();
        let needs_refresh = account
            .expires_at
            .is_some_and(|at| at <= now_ms + TOKEN_REFRESH_MARGIN_MS);
        if !needs_refresh {
            return Ok(account.clone());
        }

        let Some(refresh_token) = account
            .refresh
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Err(HubError::new(
                401,
                "TOKEN",
                "Access Token TikTok đã hết hạn. Vui lòng kết nối lại tài khoản.",
            ));
        };

        let Some(config) = self.tiktok_config().await? else {
            if account.expires_at.is_some_and(|at| at <= now_ms) {
                return Err(HubError::new(
                    401,
                    "TOKEN",
                    "Chưa cấu hình ứng dụng TikTok để làm mới Access Token đã hết hạn.",
                ));
            }
            return Ok(account.clone());
        };

        let Some(secret) = config
            .secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            if account.expires_at.is_some_and(|at| at <= now_ms) {
                return Err(HubError::new(
                    401,
                    "TOKEN",
                    "Thiếu App Secret TikTok để làm mới Access Token đã hết hạn.",
                ));
            }
            return Ok(account.clone());
        };

        if config.id.trim().is_empty() {
            if account.expires_at.is_some_and(|at| at <= now_ms) {
                return Err(HubError::new(
                    401,
                    "TOKEN",
                    "Thiếu App ID TikTok để làm mới Access Token đã hết hạn.",
                ));
            }
            return Ok(account.clone());
        }

        let refreshed = self
            .client
            .refresh_access_token(&config.id, secret, refresh_token)
            .await?;

        let updated = self
            .store
            .set_account_tokens(
                &account.account_key,
                &refreshed.access_token,
                refreshed.refresh_token.as_deref(),
                Some(refreshed.expires_at),
            )
            .await?
            .ok_or_else(|| HubError::conflict("ACCOUNT", "Tài khoản TikTok đã ngắt kết nối."))?;

        Ok(updated)
    }

    fn token_of<'a>(account: &'a StoredAccount) -> HubResult<&'a str> {
        account
            .token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                HubError::refused(
                    "Tài khoản TikTok chưa có Access Token hợp lệ. Vui lòng kết nối lại.",
                )
            })
    }

    async fn upsert_thread_activity(
        &self,
        account_key: &str,
        thread_id: &str,
        at: i64,
        snippet: Option<String>,
        is_comment: bool,
    ) -> HubResult<()> {
        let existing = self.store.get_thread(account_key, thread_id).await?;
        let incoming = PemaHubThread {
            id: thread_id.to_string(),
            name: String::new(),
            peer: None,
            at,
            snippet,
            unread: false,
            comment: is_comment,
            livestream: false,
            post: None,
            tags: Vec::new(),
            remote: None,
        };
        let merged = merge_thread(existing, incoming);
        self.store.upsert_thread(account_key, &merged).await?;
        Ok(())
    }

    pub async fn list_threads(
        &self,
        account: &StoredAccount,
        limit: i64,
        sync: bool,
    ) -> HubResult<Vec<PemaHubThread>> {
        let clamped_limit = limit.clamp(1, 200);

        if sync {
            let active = self.ensure_active_account(account).await?;
            let token = Self::token_of(&active)?;
            let page_limit = clamped_limit.clamp(1, 60);

            for conv_type in SYNC_CONVERSATION_TYPES {
                let mut cursor = 0_i64;
                for _ in 0..MAX_SYNC_PAGES_PER_TYPE {
                    let page = self
                        .client
                        .list_conversations(token, &active.id, conv_type, cursor, page_limit)
                        .await?;

                    for raw in &page.conversations {
                        if let Some(incoming) = normalize_conversation(raw) {
                            let existing = self
                                .store
                                .get_thread(&active.account_key, &incoming.id)
                                .await?;
                            let merged = merge_thread(existing, incoming);
                            self.store
                                .upsert_thread(&active.account_key, &merged)
                                .await?;
                        }
                    }

                    if !page.has_more || page.cursor == cursor {
                        break;
                    }
                    cursor = page.cursor;
                }
            }
        }

        let mut threads = self
            .store
            .list_threads(&account.account_key, clamped_limit)
            .await?;

        let missing_peers: Vec<String> = threads
            .iter()
            .filter(|t| t.name.trim().is_empty())
            .filter_map(|t| t.peer.clone())
            .collect();

        if !missing_peers.is_empty() {
            let names = self
                .store
                .contact_names(&account.account_key, &missing_peers)
                .await?;
            for thread in &mut threads {
                if thread.name.trim().is_empty() {
                    if let Some(peer) = thread.peer.as_deref() {
                        if let Some(name) = names.get(peer) {
                            thread.name = name.clone();
                        }
                    }
                }
            }
        }

        Ok(threads)
    }

    pub async fn get_conversation(
        &self,
        account: &StoredAccount,
        thread_id: &str,
        limit: i64,
        sync: bool,
    ) -> HubResult<PemaHubConversation> {
        let thread_id = validate_id(thread_id, "thread_id")?;
        let clamped_limit = limit.clamp(1, 500);

        if sync {
            let active = self.ensure_active_account(account).await?;
            let token = Self::token_of(&active)?;
            let raw_messages = self
                .client
                .list_messages(token, &active.id, thread_id)
                .await?;

            let mut thread = self
                .store
                .get_thread(&active.account_key, thread_id)
                .await?
                .unwrap_or_else(|| PemaHubThread {
                    id: thread_id.to_string(),
                    name: String::new(),
                    peer: None,
                    at: hub_proto::now_ms(),
                    snippet: None,
                    unread: false,
                    comment: false,
                    livestream: false,
                    post: None,
                    tags: Vec::new(),
                    remote: None,
                });

            let mut normalized_items = Vec::with_capacity(raw_messages.len());
            for raw in &raw_messages {
                match normalize_message(raw, &active.id, None) {
                    Ok(item) => {
                        if thread.peer.is_none() {
                            thread.peer = item.peer_id.clone();
                        }
                        if item.message.direction == Direction::In {
                            if let Some(name) = item.peer_name.as_deref().filter(|s| !s.is_empty())
                            {
                                thread.name = name.to_string();
                            }
                        }
                        if item.message.at >= thread.at {
                            thread.at = item.message.at;
                            if let Some(text) = item.message.text.as_deref() {
                                let sn = snippet_of(text);
                                if !sn.is_empty() {
                                    thread.snippet = Some(sn);
                                }
                            }
                        }
                        normalized_items.push(item);
                    }
                    Err(err) => {
                        tracing::debug!(
                            account = %active.account_key,
                            thread_id,
                            error = %err,
                            "skipping TikTok message that did not match normalization"
                        );
                    }
                }
            }

            self.store
                .upsert_thread(&active.account_key, &thread)
                .await?;

            for item in normalized_items {
                self.store
                    .upsert_message(
                        &active.account_key,
                        thread_id,
                        &item.message,
                        item.message.sender.as_deref(),
                        item.message.sender_name.as_deref(),
                        item.message.parent.as_deref(),
                    )
                    .await?;
            }
        }

        let mut messages = self
            .store
            .list_messages(&account.account_key, thread_id, clamped_limit)
            .await?;
        messages.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.id.cmp(&b.id)));
        let messages = messages.iter().map(for_browser).collect();

        let pending = self
            .store
            .pending_attempt(&account.account_key, thread_id)
            .await?
            .map(|(at, text)| PemaHubPending { at, text });

        Ok(PemaHubConversation {
            channel: Some(account.label()),
            draft: None,
            messages,
            pending,
        })
    }

    pub async fn send_text(
        &self,
        account: &StoredAccount,
        thread_id: &str,
        text: &str,
        reply_to: Option<&str>,
        request_id: Option<&str>,
    ) -> HubResult<TikTokSendOutcome> {
        let thread_id = validate_id(thread_id, "thread_id")?;
        validate_text(text)?;
        let reply_to = match reply_to.map(str::trim).filter(|s| !s.is_empty()) {
            Some(val) => Some(validate_id(val, "reply_to")?),
            None => None,
        };
        let req_id = request_id.map(str::trim).filter(|s| !s.is_empty());

        let active = self.ensure_active_account(account).await?;
        self.check_window(&active.account_key, thread_id).await?;

        let now_ms = hub_proto::now_ms();
        if let Some(id) = req_id {
            match self
                .store
                .begin_attempt(id, &active.account_key, thread_id, text, now_ms)
                .await?
            {
                AttemptStart::Started => {}
                AttemptStart::Duplicate => {
                    return Err(HubError::conflict(
                        "DUPLICATE",
                        "Yêu cầu gửi tin này đã được xử lý trước đó.",
                    ));
                }
                AttemptStart::Pending => {
                    return Err(HubError::unknown_outcome());
                }
            }
        } else if self
            .store
            .pending_attempt(&active.account_key, thread_id)
            .await?
            .is_some()
        {
            return Err(HubError::unknown_outcome());
        }

        let mut payload = json!({
            "business_id": active.id,
            "recipient_type": "CONVERSATION",
            "recipient": thread_id,
            "message_type": "TEXT",
            "text": { "body": text },
        });
        if let Some(ref_mid) = reply_to {
            payload["referenced_message_info"] = json!({
                "referenced_message_id": ref_mid,
            });
        }

        let token = Self::token_of(&active)?;
        match self.client.send_message(token, &payload).await {
            Ok(platform_message_id) => {
                let sent_at = hub_proto::now_ms();
                let stored_id = platform_message_id
                    .clone()
                    .unwrap_or_else(|| format!("tt-out-{}", Uuid::new_v4()));

                self.upsert_thread_activity(
                    &active.account_key,
                    thread_id,
                    sent_at,
                    Some(snippet_of(text)),
                    false,
                )
                .await?;

                let stored_msg = PemaHubMessage {
                    id: stored_id,
                    client_id: req_id.map(str::to_string),
                    direction: Direction::Out,
                    at: sent_at,
                    text: Some(text.to_string()),
                    images: Vec::new(),
                    can_reply: false,
                    can_private: false,
                    private_sent: false,
                    removed: false,
                    comment_id: None,
                    sender: Some(active.id.clone()),
                    sender_name: Some(active.name.clone()),
                    parent: reply_to.map(str::to_string),
                };

                self.store
                    .upsert_message(
                        &active.account_key,
                        thread_id,
                        &stored_msg,
                        Some(&active.id),
                        Some(&active.name),
                        reply_to,
                    )
                    .await?;

                if let Some(id) = req_id {
                    self.store
                        .finish_attempt(id, AttemptOutcome::Sent)
                        .await?;
                }

                Ok(TikTokSendOutcome {
                    platform_message_id,
                })
            }
            Err(ApiCallError::Rejected(err)) => {
                if let Some(id) = req_id {
                    let _ = self
                        .store
                        .finish_attempt(id, AttemptOutcome::Rejected)
                        .await;
                }
                Err(err)
            }
            Err(ApiCallError::Uncertain(_)) => {
                if let Some(id) = req_id {
                    let _ = self
                        .store
                        .finish_attempt(id, AttemptOutcome::Unknown)
                        .await;
                }
                Err(HubError::unknown_outcome())
            }
        }
    }

    async fn upload_and_send_image_only(
        &self,
        account: &StoredAccount,
        thread_id: &str,
        declared_mime: &str,
        bytes: &[u8],
        file_name: Option<&str>,
        client_id: Option<&str>,
    ) -> HubResult<(StoredAccount, Option<String>, String, String)> {
        let thread_id = validate_id(thread_id, "thread_id")?;
        let (canonical_mime, ext) = detect_allowed_image_mime(declared_mime, bytes)?;

        let active = self.ensure_active_account(account).await?;
        window::check_image_capability(&active)?;
        self.check_window(&active.account_key, thread_id).await?;

        let req_id = client_id.map(str::trim).filter(|s| !s.is_empty());
        let now_ms = hub_proto::now_ms();
        if let Some(id) = req_id {
            match self
                .store
                .begin_attempt(id, &active.account_key, thread_id, "[Ảnh]", now_ms)
                .await?
            {
                AttemptStart::Started => {}
                AttemptStart::Duplicate => {
                    return Err(HubError::conflict(
                        "DUPLICATE",
                        "Yêu cầu đã xử lý trước đó.",
                    ));
                }
                AttemptStart::Pending => {
                    return Err(HubError::unknown_outcome());
                }
            }
        } else if self
            .store
            .pending_attempt(&active.account_key, thread_id)
            .await?
            .is_some()
        {
            return Err(HubError::unknown_outcome());
        }

        let media_uuid = match self
            .store
            .put_media(&active.account_key, canonical_mime, bytes)
            .await
        {
            Ok(id) => id,
            Err(err) => {
                if let Some(id) = req_id {
                    let _ = self
                        .store
                        .finish_attempt(id, AttemptOutcome::Rejected)
                        .await;
                }
                return Err(err.into());
            }
        };
        let media_ref = format!("media:{media_uuid}");
        let safe_filename = sanitize_image_filename(file_name, ext);
        let token = match Self::token_of(&active) {
            Ok(t) => t,
            Err(err) => {
                if let Some(id) = req_id {
                    let _ = self
                        .store
                        .finish_attempt(id, AttemptOutcome::Rejected)
                        .await;
                }
                return Err(err);
            }
        };

        let tiktok_media_id = match self
            .client
            .upload_image(
                token,
                &active.id,
                canonical_mime,
                &safe_filename,
                bytes.to_vec(),
            )
            .await
        {
            Ok(mid) => mid,
            Err(err) => {
                if let Some(id) = req_id {
                    let _ = self
                        .store
                        .finish_attempt(id, AttemptOutcome::Rejected)
                        .await;
                }
                return Err(err);
            }
        };

        let payload = json!({
            "business_id": active.id,
            "recipient_type": "CONVERSATION",
            "recipient": thread_id,
            "message_type": "IMAGE",
            "image": { "media_id": tiktok_media_id },
        });

        let platform_message_id = match self.client.send_message(token, &payload).await {
            Ok(pid) => pid,
            Err(ApiCallError::Rejected(err)) => {
                if let Some(id) = req_id {
                    let _ = self
                        .store
                        .finish_attempt(id, AttemptOutcome::Rejected)
                        .await;
                }
                return Err(err);
            }
            Err(ApiCallError::Uncertain(_)) => {
                if let Some(id) = req_id {
                    let _ = self
                        .store
                        .finish_attempt(id, AttemptOutcome::Unknown)
                        .await;
                }
                return Err(HubError::unknown_outcome());
            }
        };

        let sent_at = hub_proto::now_ms();
        let stored_id = platform_message_id
            .clone()
            .unwrap_or_else(|| format!("tt-img-{}", Uuid::new_v4()));

        self.upsert_thread_activity(
            &active.account_key,
            thread_id,
            sent_at,
            Some("[Ảnh]".to_string()),
            false,
        )
        .await?;

        let stored_msg = PemaHubMessage {
            id: stored_id.clone(),
            client_id: req_id.map(str::to_string),
            direction: Direction::Out,
            at: sent_at,
            text: Some("[Ảnh]".to_string()),
            images: vec![media_ref.clone()],
            can_reply: false,
            can_private: false,
            private_sent: false,
            removed: false,
            comment_id: None,
            sender: Some(active.id.clone()),
            sender_name: Some(active.name.clone()),
            parent: None,
        };

        self.store
            .upsert_message(
                &active.account_key,
                thread_id,
                &stored_msg,
                Some(&active.id),
                Some(&active.name),
                None,
            )
            .await?;

        if let Some(id) = req_id {
            self.store
                .finish_attempt(id, AttemptOutcome::Sent)
                .await?;
        }

        Ok((active, platform_message_id, stored_id, media_ref))
    }

    async fn send_image_with_request_id(
        &self,
        account: &StoredAccount,
        thread_id: &str,
        mime: &str,
        bytes: &[u8],
        caption: Option<&str>,
        request_id: Option<&str>,
    ) -> HubResult<TikTokSendOutcome> {
        let caption_trimmed = caption.map(str::trim).filter(|s| !s.is_empty());
        if let Some(cap) = caption_trimmed {
            validate_text(cap)?;
        }

        let (active, platform_message_id, _stored_id, _media_ref) = self
            .upload_and_send_image_only(account, thread_id, mime, bytes, None, request_id)
            .await?;

        if let Some(cap) = caption_trimmed {
            self.send_text(&active, thread_id, cap, None, None).await?;
        }

        Ok(TikTokSendOutcome {
            platform_message_id,
        })
    }

    pub async fn send_image(
        &self,
        account: &StoredAccount,
        thread_id: &str,
        mime: &str,
        bytes: &[u8],
        caption: Option<&str>,
    ) -> HubResult<TikTokSendOutcome> {
        self.send_image_with_request_id(account, thread_id, mime, bytes, caption, None)
            .await
    }

    pub async fn send_media_ref(
        &self,
        account: &StoredAccount,
        thread_id: &str,
        media_ref: &str,
        caption: Option<&str>,
    ) -> HubResult<TikTokSendOutcome> {
        let media_ref = media_ref.trim();
        if media_ref.is_empty() {
            return Err(HubError::invalid("Thiếu mã tham chiếu media."));
        }

        if let Some(uuid) = parse_media_uuid(media_ref) {
            let Some((owner_key, mime, bytes)) = self.store.get_media(uuid).await? else {
                return Err(HubError::not_found("Không tìm thấy tệp ảnh đã lưu."));
            };
            if owner_key != account.account_key {
                return Err(HubError::new(
                    403,
                    "FORBIDDEN",
                    "Tệp ảnh không thuộc tài khoản TikTok này.",
                ));
            }
            return self
                .send_image(account, thread_id, &mime, &bytes, caption)
                .await;
        }

        if media_ref.starts_with("https://") {
            let photo = self.client.fetch_cdn_photo(media_ref).await?;
            return self
                .send_image(account, thread_id, &photo.mime, &photo.bytes, caption)
                .await;
        }

        Err(HubError::invalid("Mã tham chiếu media không hợp lệ."))
    }

    pub async fn comment_to_message(
        &self,
        account: &StoredAccount,
        req: &TikTokCommentReplyReq,
    ) -> HubResult<TikTokSendOutcome> {
        if !req.account_key.trim().is_empty() && req.account_key != account.account_key {
            return Err(HubError::invalid(
                "account_key trong yêu cầu không khớp với tài khoản TikTok.",
            ));
        }
        let comment_id = validate_id(&req.comment_id, "comment_id")?;
        validate_text(&req.text)?;

        let thread_id = if req.thread_id.trim().is_empty() {
            format!("comment:{comment_id}")
        } else {
            validate_id(&req.thread_id, "thread_id")?.to_string()
        };
        let req_id = req
            .request_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let active = self.ensure_active_account(account).await?;
        window::check_comment_to_message_capability(&active)?;

        let now_ms = hub_proto::now_ms();
        if let Some(id) = req_id {
            match self
                .store
                .begin_attempt(id, &active.account_key, &thread_id, &req.text, now_ms)
                .await?
            {
                AttemptStart::Started => {}
                AttemptStart::Duplicate => {
                    return Err(HubError::conflict(
                        "DUPLICATE",
                        "Yêu cầu gửi tin từ bình luận này đã được xử lý.",
                    ));
                }
                AttemptStart::Pending => {
                    return Err(HubError::unknown_outcome());
                }
            }
        } else if self
            .store
            .pending_attempt(&active.account_key, &thread_id)
            .await?
            .is_some()
        {
            return Err(HubError::unknown_outcome());
        }

        let payload = json!({
            "business_id": active.id,
            "direct_reply": {
                "reply_type": "COMMENT_REPLY",
                "comment_reply": {
                    "comment_id": comment_id,
                },
            },
            "message_type": "TEXT",
            "text": { "body": req.text },
        });

        let token = Self::token_of(&active)?;
        match self.client.send_message(token, &payload).await {
            Ok(platform_message_id) => {
                let sent_at = hub_proto::now_ms();
                let stored_id = platform_message_id
                    .clone()
                    .unwrap_or_else(|| format!("tt-cmt-{}", Uuid::new_v4()));

                self.upsert_thread_activity(
                    &active.account_key,
                    &thread_id,
                    sent_at,
                    Some(snippet_of(&req.text)),
                    true,
                )
                .await?;

                let stored_msg = PemaHubMessage {
                    id: stored_id,
                    client_id: req_id.map(str::to_string),
                    direction: Direction::Out,
                    at: sent_at,
                    text: Some(req.text.clone()),
                    images: Vec::new(),
                    can_reply: false,
                    can_private: false,
                    private_sent: true,
                    removed: false,
                    comment_id: Some(comment_id.to_string()),
                    sender: Some(active.id.clone()),
                    sender_name: Some(active.name.clone()),
                    parent: Some(comment_id.to_string()),
                };

                self.store
                    .upsert_message(
                        &active.account_key,
                        &thread_id,
                        &stored_msg,
                        Some(&active.id),
                        Some(&active.name),
                        Some(comment_id),
                    )
                    .await?;

                if let Some(id) = req_id {
                    self.store
                        .finish_attempt(id, AttemptOutcome::Sent)
                        .await?;
                }

                Ok(TikTokSendOutcome {
                    platform_message_id,
                })
            }
            Err(ApiCallError::Rejected(err)) => {
                if let Some(id) = req_id {
                    let _ = self
                        .store
                        .finish_attempt(id, AttemptOutcome::Rejected)
                        .await;
                }
                Err(err)
            }
            Err(ApiCallError::Uncertain(_)) => {
                if let Some(id) = req_id {
                    let _ = self
                        .store
                        .finish_attempt(id, AttemptOutcome::Unknown)
                        .await;
                }
                Err(HubError::unknown_outcome())
            }
        }
    }

    pub async fn push_photo(
        &self,
        account: &StoredAccount,
        req: &PushPhotoReq,
    ) -> HubResult<PushPhotoResp> {
        if req.account_key != account.account_key {
            return Err(HubError::invalid(
                "account_key không khớp với tài khoản TikTok đã chọn.",
            ));
        }

        let bytes = decode_base64(&req.data_base64)?;
        let caption_trimmed = req
            .caption
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(cap) = caption_trimmed {
            if hub_proto::leaks_prompt(cap) {
                return Err(HubError::refused(
                    "Lời kèm ảnh có dấu hiệu lộ hướng dẫn nội bộ nên không được gửi.",
                ));
            }
        }

        let (active, _platform_message_id, message_id, media_ref) = self
            .upload_and_send_image_only(
                account,
                &req.thread_id,
                &req.mime,
                &bytes,
                req.file_name.as_deref(),
                req.request_id.as_deref(),
            )
            .await?;

        if let Some(cap) = caption_trimmed {
            match self
                .send_text(&active, &req.thread_id, cap, None, None)
                .await
            {
                Ok(cap_outcome) => Ok(PushPhotoResp {
                    ok: true,
                    status: "sent".to_string(),
                    message_id,
                    caption_message_id: cap_outcome.platform_message_id,
                    media_ref: Some(media_ref),
                    sent_bytes: bytes.len(),
                    caption_error: None,
                }),
                Err(err) => Ok(PushPhotoResp {
                    ok: true,
                    status: "partial".to_string(),
                    message_id,
                    caption_message_id: None,
                    media_ref: Some(media_ref),
                    sent_bytes: bytes.len(),
                    caption_error: Some(err.message),
                }),
            }
        } else {
            Ok(PushPhotoResp {
                ok: true,
                status: "sent".to_string(),
                message_id,
                caption_message_id: None,
                media_ref: Some(media_ref),
                sent_bytes: bytes.len(),
                caption_error: None,
            })
        }
    }

    pub async fn fetch_photo(
        &self,
        account: &StoredAccount,
        q: &PhotoQuery,
    ) -> HubResult<Photo> {
        if q.k != account.account_key {
            return Err(HubError::invalid(
                "Tài khoản trong truy vấn ảnh không khớp.",
            ));
        }
        if q.index >= MAX_PHOTO_INDEX {
            return Err(HubError::not_found("Không tìm thấy ảnh được yêu cầu."));
        }
        let thread_id = validate_id(&q.id, "id")?;
        let mid = validate_id(&q.mid, "mid")?;

        let messages = self
            .store
            .list_messages(&account.account_key, thread_id, PHOTO_LOOKUP_LIMIT)
            .await?;
        let msg = messages
            .into_iter()
            .find(|m| m.id == mid)
            .ok_or_else(|| HubError::not_found("Không tìm thấy tin nhắn chứa ảnh."))?;

        let link = msg
            .images
            .get(q.index)
            .ok_or_else(|| HubError::not_found("Không tìm thấy ảnh trong tin nhắn."))?;

        let hashed = photo_ref_hash(link);
        if q.r#ref != hashed && q.r#ref != *link {
            return Err(HubError::not_found(
                "Tham chiếu ảnh đã thay đổi. Vui lòng cập nhật hội thoại.",
            ));
        }

        if let Some(uuid) = parse_media_uuid(link) {
            let Some((owner_key, mime, bytes)) = self.store.get_media(uuid).await? else {
                return Err(HubError::not_found("Không tìm thấy dữ liệu ảnh đã lưu."));
            };
            if owner_key != account.account_key {
                return Err(HubError::new(
                    403,
                    "FORBIDDEN",
                    "Ảnh không thuộc tài khoản TikTok này.",
                ));
            }
            return Ok(Photo { mime, bytes });
        }

        if link.starts_with("https://") {
            return self.client.fetch_cdn_photo(link).await;
        }

        Err(HubError::not_found("Nguồn ảnh không được hỗ trợ."))
    }

    pub async fn handle_webhook(
        &self,
        secret: &str,
        headers: &[(String, String)],
        body: &[u8],
    ) -> HubResult<Value> {
        webhook::handle_webhook(&self.store, secret, headers, body).await
    }

    pub async fn dispatch_outbox(
        &self,
        account: &StoredAccount,
        rec: &OutboxRecord,
    ) -> HubResult<TikTokSendOutcome> {
        if let Some(media_ref) = rec
            .media_ref
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return self
                .send_media_ref(account, &rec.conversation_id, media_ref, rec.text.as_deref())
                .await;
        }

        let comment_id = rec
            .metadata
            .get("comment_id")
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let is_comment_reply = rec
            .metadata
            .get("reply_type")
            .is_some_and(|v| v.eq_ignore_ascii_case("comment_reply"))
            || (comment_id.is_some()
                && rec
                    .metadata
                    .get("thread_type")
                    .is_some_and(|v| v.eq_ignore_ascii_case("comment")));

        let attempt_id = format!(
            "outbox:{}:{}:a{}",
            rec.delivery_id, rec.part_index, rec.attempts
        );

        if is_comment_reply {
            let cid = comment_id
                .ok_or_else(|| HubError::invalid("Thiếu comment_id trong metadata outbox."))?;
            let req = TikTokCommentReplyReq {
                account_key: account.account_key.clone(),
                thread_id: rec.conversation_id.clone(),
                comment_id: cid.to_string(),
                text: rec.text.clone().unwrap_or_default(),
                request_id: Some(attempt_id),
            };
            return self.comment_to_message(account, &req).await;
        }

        let text = rec.text.as_deref().unwrap_or("");
        self.send_text(
            account,
            &rec.conversation_id,
            text,
            rec.reply_to.as_deref(),
            Some(&attempt_id),
        )
        .await
    }

    async fn resolve_account_from_params(&self, params: &Value) -> HubResult<StoredAccount> {
        if let Some(acc_key) = param_str(params, &["accountKey", "account_key", "k"]) {
            let acc = self
                .store
                .get_account(acc_key)
                .await?
                .ok_or_else(|| HubError::not_found("Không tìm thấy tài khoản TikTok."))?;
            if acc.provider != HubProvider::Tiktok {
                return Err(HubError::invalid("Tài khoản được chọn không phải kênh TikTok."));
            }
            return Ok(acc);
        }
        if let Some(channel) = param_str(params, &["channel", "channelName", "channel_name"]) {
            let acc = self
                .store
                .get_account_by_channel(channel)
                .await?
                .ok_or_else(|| HubError::not_found("Không tìm thấy kênh TikTok."))?;
            if acc.provider != HubProvider::Tiktok {
                return Err(HubError::invalid("Kênh được chọn không phải TikTok."));
            }
            return Ok(acc);
        }
        Err(HubError::invalid("Thiếu tham số accountKey hoặc channel."))
    }

    async fn subscribe_account_webhook(&self, account: &StoredAccount) -> HubResult<Value> {
        self.check_account_ready(account)?;
        let config = self
            .tiktok_config()
            .await?
            .ok_or_else(|| HubError::invalid("Chưa cấu hình ứng dụng TikTok."))?;
        let app_id = config.id.trim();
        let secret = config
            .secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| HubError::invalid("Chưa lưu App Secret của ứng dụng TikTok."))?;
        let origin = config.origin.trim().trim_end_matches('/');
        if app_id.is_empty() || origin.is_empty() {
            return Err(HubError::invalid(
                "Cần lưu đầy đủ App ID, App Secret và Origin trước khi đăng ký webhook TikTok.",
            ));
        }
        let callback_url = format!("{origin}/webhook/tiktok");
        self.client
            .subscribe_webhook(app_id, secret, &callback_url)
            .await
    }

    pub async fn handle_rpc(&self, method: &str, params: Value) -> HubResult<Value> {
        match method {
            "accounts" | "list_accounts" => {
                let accounts = self
                    .store
                    .list_accounts(Some(ConnectorKind::Tiktok))
                    .await?;
                let views: Vec<_> = accounts.iter().map(StoredAccount::view).collect();
                Ok(json!({ "accounts": views }))
            }
            "check_ready" | "account_ready" => {
                let account = self.resolve_account_from_params(&params).await?;
                self.check_account_ready(&account)?;
                Ok(json!({ "ok": true, "accountKey": account.account_key }))
            }
            "window" | "check_window" => {
                let account = self.resolve_account_from_params(&params).await?;
                let thread_id = req_param_str(&params, &["threadId", "thread_id", "id"])?;
                let stats = self.check_window(&account.account_key, thread_id).await?;
                let remaining = (TIKTOK_WINDOW_MAX_MESSAGES - stats.sent_since).max(0);
                Ok(json!({
                    "ok": true,
                    "lastInbound": stats.last_inbound,
                    "sentSince": stats.sent_since,
                    "windowHours": TIKTOK_WINDOW_HOURS,
                    "maxMessages": TIKTOK_WINDOW_MAX_MESSAGES,
                    "remainingMessages": remaining,
                }))
            }
            "threads" | "list_threads" | "sync" => {
                let account = self.resolve_account_from_params(&params).await?;
                let limit = params
                    .get("limit")
                    .and_then(Value::as_i64)
                    .unwrap_or(100);
                let sync = method == "sync"
                    || params.get("sync").and_then(Value::as_bool).unwrap_or(false);
                let threads = self.list_threads(&account, limit, sync).await?;
                Ok(json!({
                    "threads": threads,
                    "channel": account.label(),
                }))
            }
            "history" | "fetch" | "conversation" | "get_conversation" => {
                let account = self.resolve_account_from_params(&params).await?;
                let thread_id = req_param_str(&params, &["threadId", "thread_id", "id"])?;
                let limit = params
                    .get("limit")
                    .and_then(Value::as_i64)
                    .unwrap_or(100);
                let sync = method == "fetch"
                    || params.get("sync").and_then(Value::as_bool).unwrap_or(false);
                let conv = self
                    .get_conversation(&account, thread_id, limit, sync)
                    .await?;
                serde_json::to_value(conv).map_err(|_| HubError::internal())
            }
            "watch" => {
                let account = self.resolve_account_from_params(&params).await?;
                let limit = params
                    .get("limit")
                    .and_then(Value::as_i64)
                    .unwrap_or(100);
                let sync = params.get("sync").and_then(Value::as_bool).unwrap_or(true);
                let threads = self.list_threads(&account, limit, sync).await?;
                let chat = if let Some(tid) = param_str(&params, &["id", "threadId", "thread_id"]) {
                    Some(self.get_conversation(&account, tid, limit, sync).await?)
                } else {
                    None
                };
                Ok(json!({
                    "threads": threads,
                    "channel": account.label(),
                    "chat": chat,
                }))
            }
            "reply" => {
                let account = self.resolve_account_from_params(&params).await?;
                let thread_id = req_param_str(&params, &["threadId", "thread_id", "id"])?;
                let request_id = param_str(&params, &["requestId", "request_id"]);

                if let Some(comment_id) = param_str(&params, &["commentId", "comment_id"]) {
                    let text = req_param_str(&params, &["text", "body", "message"])?;
                    let req = TikTokCommentReplyReq {
                        account_key: account.account_key.clone(),
                        thread_id: thread_id.to_string(),
                        comment_id: comment_id.to_string(),
                        text: text.to_string(),
                        request_id: request_id.map(str::to_string),
                    };
                    self.comment_to_message(&account, &req).await?;
                } else if let Some(raw_image) = param_str(
                    &params,
                    &[
                        "image",
                        "dataBase64",
                        "data_base64",
                        "imageBase64",
                        "image_base64",
                    ],
                ) {
                    let fallback_mime =
                        param_str(&params, &["mime", "mimeType", "mime_type"]).unwrap_or("");
                    let (mime, b64_payload) = parse_image_payload(raw_image, fallback_mime)?;
                    let bytes = decode_base64(b64_payload)?;
                    let caption = param_str(&params, &["caption", "text", "body", "message"]);
                    self.send_image_with_request_id(
                        &account,
                        thread_id,
                        mime,
                        &bytes,
                        caption,
                        request_id,
                    )
                    .await?;
                } else {
                    let text = req_param_str(&params, &["text", "body", "message"])?;
                    let reply_to = param_str(&params, &["replyTo", "reply_to", "quote"]);
                    self.send_text(&account, thread_id, text, reply_to, request_id)
                        .await?;
                }

                let conv = self
                    .get_conversation(&account, thread_id, 100, false)
                    .await?;
                serde_json::to_value(conv).map_err(|_| HubError::internal())
            }
            "send" | "send_text" => {
                let account = self.resolve_account_from_params(&params).await?;
                let thread_id = req_param_str(&params, &["threadId", "thread_id", "id"])?;
                let text = req_param_str(&params, &["text", "body", "message"])?;
                let reply_to = param_str(&params, &["replyTo", "reply_to", "quote"]);
                let request_id = param_str(&params, &["requestId", "request_id"]);
                let outcome = self
                    .send_text(&account, thread_id, text, reply_to, request_id)
                    .await?;
                serde_json::to_value(outcome).map_err(|_| HubError::internal())
            }
            "send_image" => {
                let account = self.resolve_account_from_params(&params).await?;
                let thread_id = req_param_str(&params, &["threadId", "thread_id", "id"])?;
                let mime = param_str(&params, &["mime", "mimeType", "mime_type"]).unwrap_or("");
                let data_b64 = req_param_str(
                    &params,
                    &["dataBase64", "data_base64", "imageBase64", "image_base64", "image"],
                )?;
                let caption = param_str(&params, &["caption", "text"]);
                let bytes = decode_base64(data_b64)?;
                let outcome = self
                    .send_image(&account, thread_id, mime, &bytes, caption)
                    .await?;
                serde_json::to_value(outcome).map_err(|_| HubError::internal())
            }
            "send_media_ref" => {
                let account = self.resolve_account_from_params(&params).await?;
                let thread_id = req_param_str(&params, &["threadId", "thread_id", "id"])?;
                let media_ref = req_param_str(&params, &["mediaRef", "media_ref"])?;
                let caption = param_str(&params, &["caption", "text"]);
                let outcome = self
                    .send_media_ref(&account, thread_id, media_ref, caption)
                    .await?;
                serde_json::to_value(outcome).map_err(|_| HubError::internal())
            }
            "comment_reply" | "comment_to_message" => {
                let account = self.resolve_account_from_params(&params).await?;
                let req = TikTokCommentReplyReq {
                    account_key: account.account_key.clone(),
                    thread_id: param_str(&params, &["threadId", "thread_id", "id"])
                        .unwrap_or("")
                        .to_string(),
                    comment_id: req_param_str(&params, &["commentId", "comment_id"])?.to_string(),
                    text: req_param_str(&params, &["text", "body", "message"])?.to_string(),
                    request_id: param_str(&params, &["requestId", "request_id"])
                        .map(str::to_string),
                };
                let outcome = self.comment_to_message(&account, &req).await?;
                serde_json::to_value(outcome).map_err(|_| HubError::internal())
            }
            "push_photo" => {
                let req: PushPhotoReq = serde_json::from_value(params).map_err(|_| {
                    HubError::invalid("Tham số push_photo không đúng định dạng.")
                })?;
                let account = self
                    .store
                    .get_account(&req.account_key)
                    .await?
                    .ok_or_else(|| HubError::not_found("Không tìm thấy tài khoản TikTok."))?;
                let resp = self.push_photo(&account, &req).await?;
                serde_json::to_value(resp).map_err(|_| HubError::internal())
            }
            "resolve" | "resolve_pending" => {
                let account = self.resolve_account_from_params(&params).await?;
                let thread_id = req_param_str(&params, &["threadId", "thread_id", "id"])?;
                self.store
                    .resolve_pending(&account.account_key, thread_id)
                    .await?;
                let conv = self
                    .get_conversation(&account, thread_id, 100, false)
                    .await?;
                serde_json::to_value(conv).map_err(|_| HubError::internal())
            }
            "subscribe" => {
                let account = self.resolve_account_from_params(&params).await?;
                self.subscribe_account_webhook(&account).await
            }
            _ => Err(HubError::invalid(format!(
                "Thao tác RPC TikTok không được hỗ trợ: {method}."
            ))),
        }
    }
}

fn parse_media_uuid(raw: &str) -> Option<Uuid> {
    let trimmed = raw.trim();
    let candidate = trimmed.strip_prefix("media:").unwrap_or(trimmed);
    Uuid::parse_str(candidate).ok()
}

fn parse_image_payload<'a>(raw: &'a str, fallback_mime: &'a str) -> HubResult<(&'a str, &'a str)> {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("data:") {
        let (meta, payload) = rest.split_once(";base64,").ok_or_else(|| {
            HubError::invalid("Nội dung ảnh không phải data URL base64 hợp lệ.")
        })?;
        let data_mime = meta.split(';').next().unwrap_or("").trim();
        let mime = if data_mime.is_empty() {
            fallback_mime
        } else {
            data_mime
        };
        Ok((mime, payload))
    } else {
        Ok((fallback_mime, trimmed))
    }
}

fn param_str<'a>(params: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        params
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    })
}

fn req_param_str<'a>(params: &'a Value, keys: &[&str]) -> HubResult<&'a str> {
    param_str(params, keys).ok_or_else(|| {
        HubError::invalid(format!(
            "Thiếu tham số bắt buộc: {}.",
            keys.first().copied().unwrap_or("param")
        ))
    })
}
