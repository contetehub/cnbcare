use std::sync::Arc;

use hub_proto::{
    account_key, channel_name, leaks_prompt, now_ms, ConnectorKind, Direction, HubError,
    HubProvider, HubResult, OutboxRecord, PemaHubConversation, PemaHubMessage, PemaHubPending,
    PemaHubThread, Photo, PhotoQuery, PushPhotoReq, PushPhotoResp, MAX_ID_CHARS,
};
use hub_store::{AttemptOutcome, AttemptStart, HubStore, ProviderConfig, StoredAccount};
use serde_json::{json, Value};
use tokio::sync::RwLock;
use uuid::Uuid;

use crate::client::{ApiError, PancakeClient, UserPage};
use crate::normalize::{
    for_browser_message, max_text_chars, reply_window_hours, sub_channel, truncate_chars,
    SubChannel,
};
use crate::photo::{self, decode_and_validate_photo};
use crate::sandbox;
use crate::webhook;
use crate::{ReplyCommentReq, SandboxInboundReq, SandboxInboundResp, SendOutcome};

const COMMENT_PRIVATE_WINDOW_MS: i64 = 7 * 86_400_000;
const PAGE_CACHE_TTL_MS: i64 = 5 * 60_000;
const PANCAKE_USER_CONFIG_ID: &str = "pancake-user";

#[derive(Clone)]
struct CachedPageList {
    user_token: String,
    pages: Vec<UserPage>,
    fetched_at: i64,
}

/// Dịch vụ nghiệp vụ kênh Pancake/Facebook và FB Sandbox.
#[derive(Clone)]
pub struct PancakeService {
    store: HubStore,
    client: PancakeClient,
    page_cache: Arc<RwLock<Option<CachedPageList>>>,
}

impl PancakeService {
    pub fn new(store: HubStore) -> anyhow::Result<Self> {
        let client = PancakeClient::new()?;
        Ok(Self {
            store,
            client,
            page_cache: Arc::new(RwLock::new(None)),
        })
    }

    pub async fn list_threads(
        &self,
        account: &StoredAccount,
        limit: i64,
        sync: bool,
    ) -> HubResult<Vec<PemaHubThread>> {
        let limit = limit.clamp(1, 500);
        if sync && !account.is_sandbox() {
            let fetched = self
                .client
                .list_conversations(account, limit as usize, false)
                .await?;
            for thread in &fetched {
                self.store
                    .upsert_thread(&account.account_key, thread)
                    .await?;
            }
        }
        self.store
            .list_threads(&account.account_key, limit)
            .await
            .map_err(HubError::from)
    }

    pub async fn get_conversation(
        &self,
        account: &StoredAccount,
        thread_id: &str,
        limit: i64,
        sync: bool,
    ) -> HubResult<PemaHubConversation> {
        let limit = limit.clamp(1, 500);
        let thread = self
            .store
            .get_thread(&account.account_key, thread_id)
            .await?;

        if sync && !account.is_sandbox() {
            if let Some(ref t) = thread {
                let fetched = self.client.fetch_messages(account, t, 0).await?;
                for msg in &fetched {
                    self.store
                        .upsert_message(
                            &account.account_key,
                            thread_id,
                            msg,
                            msg.sender.as_deref(),
                            msg.sender_name.as_deref(),
                            msg.parent.as_deref(),
                        )
                        .await?;
                }
            }
        }

        let mut messages = self
            .store
            .list_messages(&account.account_key, thread_id, limit)
            .await?;
        messages.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.id.cmp(&b.id)));
        let messages = messages.into_iter().map(for_browser_message).collect();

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
    ) -> HubResult<SendOutcome> {
        if leaks_prompt(text) {
            return Err(HubError::refused(
                "Câu trả lời có dấu hiệu lộ hướng dẫn nội bộ nên không được gửi.",
            ));
        }
        let body = text.trim();
        if body.is_empty() {
            return Err(HubError::invalid("Nội dung tin nhắn không được để trống."));
        }
        let limit = max_text_chars(account);
        if body.chars().count() > limit {
            return Err(HubError::invalid(format!(
                "Nội dung tin nhắn vượt quá giới hạn {limit} ký tự."
            )));
        }
        if thread_id.trim().is_empty() {
            return Err(HubError::invalid("Thiếu mã hội thoại."));
        }

        let now = now_ms();
        self.acquire_send_slot(account, thread_id, body, request_id, now)
            .await?;

        if account.is_sandbox() {
            let msg_id = format!("sb-out-{}", Uuid::new_v4().simple());
            let saved_id = match sandbox::record_sandbox_outbound(
                &self.store,
                account,
                thread_id,
                msg_id,
                request_id.map(str::to_string),
                Some(body.to_string()),
                Vec::new(),
                reply_to.map(str::to_string),
                now,
                None,
            )
            .await
            {
                Ok(id) => id,
                Err(err) => {
                    self.finish_if_present(request_id, AttemptOutcome::Rejected)
                        .await;
                    return Err(err);
                }
            };
            self.finish_if_present(request_id, AttemptOutcome::Sent)
                .await;
            return Ok(SendOutcome {
                platform_message_id: Some(saved_id),
            });
        }

        let mut thread = match self
            .store
            .get_thread(&account.account_key, thread_id)
            .await
        {
            Ok(Some(t)) => t,
            Ok(None) => {
                self.finish_if_present(request_id, AttemptOutcome::Rejected)
                    .await;
                return Err(HubError::not_found("Không tìm thấy hội thoại."));
            }
            Err(err) => {
                self.finish_if_present(request_id, AttemptOutcome::Rejected)
                    .await;
                return Err(HubError::from(err));
            }
        };

        if thread.comment {
            self.finish_if_present(request_id, AttemptOutcome::Rejected)
                .await;
            return Err(HubError::new(
                400,
                "COMMENT",
                "Hội thoại bình luận cần dùng thao tác trả lời bình luận.",
            ));
        }

        if let Err(err) = self.check_inbox_window(account, thread_id, now).await {
            self.finish_if_present(request_id, AttemptOutcome::Rejected)
                .await;
            return Err(err);
        }

        let mut payload = json!({
            "action": "reply_inbox",
            "message": body,
        });
        if let Some(quote) = reply_to.filter(|s| !s.trim().is_empty()) {
            payload["reply_message_id"] = Value::String(quote.to_string());
        }

        match self.client.post_message(account, &thread, &payload).await {
            Ok(platform_id) => {
                let sent_at = now_ms();
                let msg = PemaHubMessage {
                    id: platform_id.clone(),
                    client_id: request_id.map(str::to_string),
                    direction: Direction::Out,
                    at: sent_at,
                    text: Some(body.to_string()),
                    images: Vec::new(),
                    can_reply: false,
                    can_private: false,
                    private_sent: false,
                    removed: false,
                    comment_id: None,
                    sender: Some(account.id.clone()),
                    sender_name: Some(account.name.clone()),
                    parent: reply_to.map(str::to_string),
                };
                self.store
                    .upsert_message(
                        &account.account_key,
                        thread_id,
                        &msg,
                        Some(&account.id),
                        Some(&account.name),
                        reply_to,
                    )
                    .await?;
                thread.at = thread.at.max(sent_at);
                thread.snippet = Some(truncate_chars(body, 140));
                thread.unread = false;
                self.store
                    .upsert_thread(&account.account_key, &thread)
                    .await?;
                self.finish_if_present(request_id, AttemptOutcome::Sent)
                    .await;
                Ok(SendOutcome {
                    platform_message_id: Some(platform_id),
                })
            }
            Err(ApiError::Rejected(err)) => {
                self.finish_if_present(request_id, AttemptOutcome::Rejected)
                    .await;
                Err(err)
            }
            Err(ApiError::Unknown(err)) => {
                self.finish_if_present(request_id, AttemptOutcome::Unknown)
                    .await;
                Err(err)
            }
        }
    }

    pub async fn send_media(
        &self,
        account: &StoredAccount,
        thread_id: &str,
        media_ref: &str,
        caption: Option<&str>,
    ) -> HubResult<SendOutcome> {
        self.send_media_with_request_id(account, thread_id, media_ref, caption, None)
            .await
    }

    async fn send_media_with_request_id(
        &self,
        account: &StoredAccount,
        thread_id: &str,
        media_ref: &str,
        caption: Option<&str>,
        request_id: Option<&str>,
    ) -> HubResult<SendOutcome> {
        let clean_caption = caption.map(str::trim).filter(|s| !s.is_empty());
        if let Some(cap) = clean_caption {
            if leaks_prompt(cap) {
                return Err(HubError::refused(
                    "Nội dung chú thích có dấu hiệu lộ hướng dẫn nội bộ nên không được gửi.",
                ));
            }
            let limit = max_text_chars(account);
            if cap.chars().count() > limit {
                return Err(HubError::invalid(format!(
                    "Nội dung chú thích vượt quá giới hạn {limit} ký tự."
                )));
            }
        }
        if thread_id.trim().is_empty() {
            return Err(HubError::invalid("Thiếu mã hội thoại."));
        }

        let (canonical_ref, mime, bytes) = self.resolve_media_input(account, media_ref).await?;
        let outcome = self
            .send_media_only(
                account,
                thread_id,
                &canonical_ref,
                &mime,
                &bytes,
                None,
                request_id,
            )
            .await?;

        if let Some(cap) = clean_caption {
            self.send_text(account, thread_id, cap, None, None).await?;
        }

        Ok(outcome)
    }

    pub async fn send_typing(&self, account: &StoredAccount, thread_id: &str) -> HubResult<()> {
        if account.is_sandbox() {
            return Ok(());
        }
        if let Some(thread) = self
            .store
            .get_thread(&account.account_key, thread_id)
            .await?
        {
            if let Some(peer) = thread.peer.as_deref() {
                self.client.send_facebook_typing(account, peer).await?;
            }
        }
        Ok(())
    }

    pub async fn reply_comment(
        &self,
        account: &StoredAccount,
        req: &ReplyCommentReq,
    ) -> HubResult<SendOutcome> {
        if account.account_key != req.account_key {
            return Err(HubError::invalid("Tài khoản không khớp với yêu cầu."));
        }
        if leaks_prompt(&req.text) {
            return Err(HubError::refused(
                "Câu trả lời có dấu hiệu lộ hướng dẫn nội bộ nên không được gửi.",
            ));
        }
        let body = req.text.trim();
        if body.is_empty() {
            return Err(HubError::invalid("Nội dung trả lời không được để trống."));
        }
        let limit = max_text_chars(account);
        if body.chars().count() > limit {
            return Err(HubError::invalid(format!(
                "Nội dung trả lời vượt quá giới hạn {limit} ký tự."
            )));
        }
        if req.thread_id.trim().is_empty() || req.comment_id.trim().is_empty() {
            return Err(HubError::invalid("Thiếu mã hội thoại hoặc mã bình luận."));
        }

        let now = now_ms();
        let attempt_text = if req.private_reply {
            "[Tin riêng từ bình luận]"
        } else {
            body
        };
        let req_id = req.request_id.as_deref();
        self.acquire_send_slot(account, &req.thread_id, attempt_text, req_id, now)
            .await?;

        let mut thread = match self
            .store
            .get_thread(&account.account_key, &req.thread_id)
            .await
        {
            Ok(Some(t)) => t,
            Ok(None) => {
                self.finish_if_present(req_id, AttemptOutcome::Rejected)
                    .await;
                return Err(HubError::not_found("Không tìm thấy hội thoại bình luận."));
            }
            Err(err) => {
                self.finish_if_present(req_id, AttemptOutcome::Rejected)
                    .await;
                return Err(HubError::from(err));
            }
        };

        if !thread.comment || thread.livestream {
            self.finish_if_present(req_id, AttemptOutcome::Rejected)
                .await;
            return Err(HubError::new(
                400,
                "COMMENT",
                "Hội thoại này không hỗ trợ trả lời bình luận.",
            ));
        }

        let messages = match self
            .store
            .list_messages(&account.account_key, &req.thread_id, 500)
            .await
        {
            Ok(list) => list,
            Err(err) => {
                self.finish_if_present(req_id, AttemptOutcome::Rejected)
                    .await;
                return Err(HubError::from(err));
            }
        };
        let target = messages
            .into_iter()
            .find(|m| m.id == req.comment_id || m.comment_id.as_deref() == Some(&req.comment_id));

        if account.is_sandbox() {
            let msg_id = format!("sb-cmt-{}", Uuid::new_v4().simple());
            if req.private_reply {
                if let Some(mut tmsg) = target {
                    tmsg.private_sent = true;
                    tmsg.can_private = false;
                    self.store
                        .upsert_message(
                            &account.account_key,
                            &req.thread_id,
                            &tmsg,
                            tmsg.sender.as_deref(),
                            tmsg.sender_name.as_deref(),
                            tmsg.parent.as_deref(),
                        )
                        .await?;
                }
            } else {
                sandbox::record_sandbox_outbound(
                    &self.store,
                    account,
                    &req.thread_id,
                    msg_id.clone(),
                    req.request_id.clone(),
                    Some(body.to_string()),
                    Vec::new(),
                    Some(req.comment_id.clone()),
                    now,
                    None,
                )
                .await?;
            }
            self.finish_if_present(req_id, AttemptOutcome::Sent).await;
            return Ok(SendOutcome {
                platform_message_id: Some(msg_id),
            });
        }

        let Some(mut target_msg) = target else {
            self.finish_if_present(req_id, AttemptOutcome::Rejected)
                .await;
            return Err(HubError::new(
                404,
                "COMMENT",
                "Không tìm thấy bình luận mục tiêu. Hãy đồng bộ lại hội thoại.",
            ));
        };

        let payload = if req.private_reply {
            let sender_id = target_msg.sender.as_deref().filter(|s| !s.is_empty());
            let post_id = thread.post.as_deref().filter(|s| !s.is_empty());
            if target_msg.direction != Direction::In
                || !target_msg.can_private
                || target_msg.private_sent
                || target_msg.removed
                || sender_id.is_none()
                || post_id.is_none()
            {
                self.finish_if_present(req_id, AttemptOutcome::Rejected)
                    .await;
                return Err(HubError::new(
                    422,
                    "PRIVATE",
                    "Pancake không cho phép nhắn riêng từ bình luận này.",
                ));
            }
            if now < target_msg.at || now - target_msg.at >= COMMENT_PRIVATE_WINDOW_MS {
                self.finish_if_present(req_id, AttemptOutcome::Rejected)
                    .await;
                return Err(HubError::new(
                    422,
                    "WINDOW",
                    "Đã quá 7 ngày từ lúc khách bình luận.",
                ));
            }
            json!({
                "action": "private_replies",
                "message_id": target_msg.id,
                "post_id": post_id.unwrap_or_default(),
                "from_id": sender_id.unwrap_or_default(),
                "message": body,
            })
        } else {
            if target_msg.direction != Direction::In
                || !target_msg.can_reply
                || target_msg.removed
            {
                self.finish_if_present(req_id, AttemptOutcome::Rejected)
                    .await;
                return Err(HubError::new(
                    422,
                    "COMMENT",
                    "Bình luận này không thể trả lời công khai.",
                ));
            }
            json!({
                "action": "reply_comment",
                "message_id": target_msg.id,
                "message": body,
            })
        };

        match self.client.post_message(account, &thread, &payload).await {
            Ok(platform_id) => {
                if req.private_reply {
                    target_msg.private_sent = true;
                    target_msg.can_private = false;
                    self.store
                        .upsert_message(
                            &account.account_key,
                            &req.thread_id,
                            &target_msg,
                            target_msg.sender.as_deref(),
                            target_msg.sender_name.as_deref(),
                            target_msg.parent.as_deref(),
                        )
                        .await?;
                } else {
                    let sent_at = now_ms();
                    let reply_msg = PemaHubMessage {
                        id: platform_id.clone(),
                        client_id: req.request_id.clone(),
                        direction: Direction::Out,
                        at: sent_at,
                        text: Some(body.to_string()),
                        images: Vec::new(),
                        can_reply: false,
                        can_private: false,
                        private_sent: false,
                        removed: false,
                        comment_id: Some(platform_id.clone()),
                        sender: Some(account.id.clone()),
                        sender_name: Some(account.name.clone()),
                        parent: Some(target_msg.id.clone()),
                    };
                    self.store
                        .upsert_message(
                            &account.account_key,
                            &req.thread_id,
                            &reply_msg,
                            Some(&account.id),
                            Some(&account.name),
                            Some(&target_msg.id),
                        )
                        .await?;
                    thread.at = thread.at.max(sent_at);
                    thread.snippet = Some(truncate_chars(body, 140));
                    thread.unread = false;
                    self.store
                        .upsert_thread(&account.account_key, &thread)
                        .await?;
                }
                self.finish_if_present(req_id, AttemptOutcome::Sent).await;
                Ok(SendOutcome {
                    platform_message_id: Some(platform_id),
                })
            }
            Err(ApiError::Rejected(err)) => {
                self.finish_if_present(req_id, AttemptOutcome::Rejected)
                    .await;
                Err(err)
            }
            Err(ApiError::Unknown(err)) => {
                self.finish_if_present(req_id, AttemptOutcome::Unknown)
                    .await;
                Err(err)
            }
        }
    }

    pub async fn push_photo(
        &self,
        account: &StoredAccount,
        req: &PushPhotoReq,
    ) -> HubResult<PushPhotoResp> {
        if account.account_key != req.account_key {
            return Err(HubError::invalid("Tài khoản không khớp với yêu cầu đẩy ảnh."));
        }
        if req.thread_id.trim().is_empty() {
            return Err(HubError::invalid("Thiếu mã hội thoại để gửi ảnh."));
        }

        let clean_caption = req
            .caption
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(cap) = clean_caption {
            if leaks_prompt(cap) {
                return Err(HubError::refused(
                    "Lời dặn đính kèm có dấu hiệu lộ hướng dẫn nội bộ nên không được gửi.",
                ));
            }
            let limit = max_text_chars(account);
            if cap.chars().count() > limit {
                return Err(HubError::invalid(format!(
                    "Lời dặn vượt quá giới hạn {limit} ký tự."
                )));
            }
        }

        let (mime, bytes) = decode_and_validate_photo(&req.data_base64, Some(&req.mime))?;
        let sent_bytes = bytes.len();
        let uuid = self
            .store
            .put_media(&account.account_key, mime, &bytes)
            .await?;
        let media_ref = format!("blob:{uuid}");

        let photo_label = req
            .file_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_chars(s, 200));

        if account.is_sandbox() {
            let now = now_ms();
            let photo_msg_id = format!("sb-photo-{}", Uuid::new_v4().simple());
            sandbox::record_sandbox_outbound(
                &self.store,
                account,
                &req.thread_id,
                photo_msg_id.clone(),
                req.request_id.clone(),
                photo_label.or_else(|| Some("[Ảnh khám]".to_string())),
                vec![media_ref.clone()],
                None,
                now,
                req.patient_id.as_deref(),
            )
            .await?;

            let mut caption_message_id = None;
            if let Some(cap) = clean_caption {
                let cap_id = format!("sb-caption-{}", Uuid::new_v4().simple());
                sandbox::record_sandbox_outbound(
                    &self.store,
                    account,
                    &req.thread_id,
                    cap_id.clone(),
                    None,
                    Some(cap.to_string()),
                    Vec::new(),
                    None,
                    now + 1,
                    req.patient_id.as_deref(),
                )
                .await?;
                caption_message_id = Some(cap_id);
            }

            return Ok(PushPhotoResp {
                ok: true,
                status: "sent".to_string(),
                message_id: photo_msg_id,
                caption_message_id,
                media_ref: Some(media_ref),
                sent_bytes,
                caption_error: None,
            });
        }

        let beat1 = self
            .send_media_only(
                account,
                &req.thread_id,
                &media_ref,
                mime,
                &bytes,
                photo_label.as_deref(),
                req.request_id.as_deref(),
            )
            .await?;
        let message_id = beat1
            .platform_message_id
            .unwrap_or_else(|| format!("photo-{}", Uuid::new_v4().simple()));

        if let Some(cap) = clean_caption {
            match self.send_text(account, &req.thread_id, cap, None, None).await {
                Ok(beat2) => Ok(PushPhotoResp {
                    ok: true,
                    status: "sent".to_string(),
                    message_id,
                    caption_message_id: beat2.platform_message_id,
                    media_ref: Some(media_ref),
                    sent_bytes,
                    caption_error: None,
                }),
                Err(err) => Ok(PushPhotoResp {
                    ok: true,
                    status: "partial".to_string(),
                    message_id,
                    caption_message_id: None,
                    media_ref: Some(media_ref),
                    sent_bytes,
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
                sent_bytes,
                caption_error: None,
            })
        }
    }

    pub async fn fetch_photo(
        &self,
        account: &StoredAccount,
        q: &PhotoQuery,
    ) -> HubResult<Photo> {
        photo::fetch_photo(&self.store, &self.client, account, q).await
    }

    pub async fn handle_webhook(
        &self,
        secret: &str,
        headers: &[(String, String)],
        body: &[u8],
    ) -> HubResult<Value> {
        webhook::handle_webhook(&self.store, secret, headers, body).await
    }

    pub async fn ensure_sandbox_thread(
        &self,
        thread_id: Option<&str>,
        customer_name: Option<&str>,
        customer_id: Option<&str>,
    ) -> HubResult<PemaHubThread> {
        sandbox::ensure_sandbox_thread(&self.store, thread_id, customer_name, customer_id).await
    }

    pub async fn simulate_inbound(
        &self,
        req: &SandboxInboundReq,
    ) -> HubResult<SandboxInboundResp> {
        sandbox::simulate_inbound(&self.store, req).await
    }

    pub async fn dispatch_outbox(
        &self,
        account: &StoredAccount,
        rec: &OutboxRecord,
    ) -> HubResult<SendOutcome> {
        if let Some(ref text) = rec.text {
            if leaks_prompt(text) {
                return Err(HubError::refused(
                    "Câu trả lời có dấu hiệu lộ hướng dẫn nội bộ nên không được gửi.",
                ));
            }
        }

        if account.is_sandbox() {
            let now = now_ms();
            let candidate = format!("sb-out-{}-{}", rec.delivery_id, rec.part_index);
            let msg_id = if candidate.chars().count() <= MAX_ID_CHARS {
                candidate
            } else {
                format!("sb-out-{}", Uuid::new_v4().simple())
            };
            let images = rec
                .media_ref
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| vec![s.to_string()])
                .unwrap_or_default();
            let text = rec
                .text
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if text.is_none() && images.is_empty() {
                return Err(HubError::invalid(
                    "Bản ghi hàng đợi gửi không có nội dung hoặc ảnh.",
                ));
            }
            let saved = sandbox::record_sandbox_outbound(
                &self.store,
                account,
                &rec.conversation_id,
                msg_id,
                Some(rec.delivery_id.clone()),
                text,
                images,
                rec.reply_to.clone(),
                now,
                rec.user_id.as_deref(),
            )
            .await?;
            return Ok(SendOutcome {
                platform_message_id: Some(saved),
            });
        }

        if let Some(media_ref) = rec
            .media_ref
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return self
                .send_media(account, &rec.conversation_id, media_ref, rec.text.as_deref())
                .await;
        }

        let text = rec
            .text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| HubError::invalid("Bản ghi hàng đợi gửi thiếu nội dung tin nhắn."))?;
        let attempt_id = format!("outbox:{}:{}", rec.id, rec.attempts);
        self.send_text(
            account,
            &rec.conversation_id,
            text,
            rec.reply_to.as_deref(),
            Some(&attempt_id),
        )
        .await
    }

    pub async fn handle_rpc(&self, method: &str, params: Value) -> HubResult<Value> {
        match method {
            "threads" | "list_threads" | "sync" | "sync_threads" => {
                let acc = self.resolve_account(&params).await?;
                let limit = param_i64(&params, &["limit"]).unwrap_or(100);
                let sync = matches!(method, "sync" | "sync_threads")
                    || param_bool(&params, &["sync"]).unwrap_or(false);
                if sync && !acc.is_sandbox() && param_bool(&params, &["comments"]).unwrap_or(false) {
                    let fetched = self
                        .client
                        .list_conversations(&acc, limit.clamp(1, 500) as usize, true)
                        .await?;
                    for t in &fetched {
                        self.store.upsert_thread(&acc.account_key, t).await?;
                    }
                }
                let threads = self.list_threads(&acc, limit, sync).await?;
                Ok(json!({
                    "threads": threads,
                    "channel": acc.label(),
                }))
            }
            "history" | "conversation" | "get_conversation" | "fetch" | "sync_conversation" => {
                let acc = self.resolve_account(&params).await?;
                let tid = req_param_str(&params, &["id", "threadId", "thread_id"])?;
                let limit = param_i64(&params, &["limit"]).unwrap_or(100);
                let sync = matches!(method, "fetch" | "sync_conversation")
                    || param_bool(&params, &["sync"]).unwrap_or(false);
                let conv = self.get_conversation(&acc, tid, limit, sync).await?;
                Ok(serde_json::to_value(conv).unwrap_or_else(|_| json!({})))
            }
            "watch" => {
                let acc = self.resolve_account(&params).await?;
                let limit = param_i64(&params, &["limit"]).unwrap_or(100);
                let sync = !acc.is_sandbox();
                if sync && param_bool(&params, &["comments"]).unwrap_or(false) {
                    let fetched = self
                        .client
                        .list_conversations(&acc, limit.clamp(1, 500) as usize, true)
                        .await?;
                    for t in &fetched {
                        self.store.upsert_thread(&acc.account_key, t).await?;
                    }
                }
                let threads = self.list_threads(&acc, limit, sync).await?;
                let chat = if let Some(tid) = param_str(&params, &["id", "threadId", "thread_id"]) {
                    Some(self.get_conversation(&acc, tid, limit, sync).await?)
                } else {
                    None
                };
                Ok(json!({
                    "threads": threads,
                    "channel": acc.label(),
                    "chat": chat,
                }))
            }
            "reply" => {
                let acc = self.resolve_account(&params).await?;
                let tid = req_param_str(&params, &["id", "threadId", "thread_id"])?;
                let private_reply =
                    param_bool(&params, &["privateReply", "private_reply"]).unwrap_or(false);
                let public_reply =
                    param_bool(&params, &["publicReply", "public_reply"]).unwrap_or(false);
                let comment_id = param_str(&params, &["commentId", "comment_id"]);
                let req_id = param_str(&params, &["requestId", "request_id"]);

                if private_reply || public_reply || comment_id.is_some() {
                    let cid = comment_id
                        .ok_or_else(|| HubError::invalid("Thiếu mã bình luận cần trả lời."))?;
                    let text = req_param_str(&params, &["text", "message"])?;
                    self.reply_comment(
                        &acc,
                        &ReplyCommentReq {
                            account_key: acc.account_key.clone(),
                            thread_id: tid.to_string(),
                            comment_id: cid.to_string(),
                            text: text.to_string(),
                            private_reply,
                            request_id: req_id.map(str::to_string),
                        },
                    )
                    .await?;
                } else if let Some(media) = param_str(&params, &["mediaRef", "media_ref", "image"])
                {
                    let caption = param_str(&params, &["caption", "text"]);
                    self.send_media_with_request_id(&acc, tid, media, caption, req_id)
                        .await?;
                } else {
                    let text = req_param_str(&params, &["text", "message"])?;
                    let reply_to = param_str(&params, &["replyTo", "reply_to", "quote"]);
                    self.send_text(&acc, tid, text, reply_to, req_id).await?;
                }

                let conv = self.get_conversation(&acc, tid, 100, false).await?;
                serde_json::to_value(conv).map_err(|_| HubError::internal())
            }
            "send_text" => {
                let acc = self.resolve_account(&params).await?;
                let tid = req_param_str(&params, &["id", "threadId", "thread_id"])?;
                let req_id = param_str(&params, &["requestId", "request_id"]);
                let text = req_param_str(&params, &["text", "message"])?;
                let reply_to = param_str(&params, &["replyTo", "reply_to", "quote"]);
                let outcome = self.send_text(&acc, tid, text, reply_to, req_id).await?;
                Ok(serde_json::to_value(outcome).unwrap_or_else(|_| json!({})))
            }
            "reply_comment" => {
                let req: ReplyCommentReq = serde_json::from_value(params)
                    .map_err(|_| HubError::invalid("Tham số reply_comment không hợp lệ."))?;
                let acc = self.resolve_account_by_key(&req.account_key).await?;
                let outcome = self.reply_comment(&acc, &req).await?;
                Ok(serde_json::to_value(outcome).unwrap_or_else(|_| json!({})))
            }
            "send_media" => {
                let acc = self.resolve_account(&params).await?;
                let tid = req_param_str(&params, &["id", "threadId", "thread_id"])?;
                let media_ref = req_param_str(&params, &["mediaRef", "media_ref", "image"])?;
                let caption = param_str(&params, &["caption", "text"]);
                let req_id = param_str(&params, &["requestId", "request_id"]);
                let outcome = self
                    .send_media_with_request_id(&acc, tid, media_ref, caption, req_id)
                    .await?;
                Ok(serde_json::to_value(outcome).unwrap_or_else(|_| json!({})))
            }
            "push_photo" => {
                let req: PushPhotoReq = serde_json::from_value(params)
                    .map_err(|_| HubError::invalid("Tham số push_photo không hợp lệ."))?;
                let acc = self.resolve_account_by_key(&req.account_key).await?;
                let resp = self.push_photo(&acc, &req).await?;
                Ok(serde_json::to_value(resp).unwrap_or_else(|_| json!({})))
            }
            "typing" | "send_typing" => {
                let acc = self.resolve_account(&params).await?;
                let tid = req_param_str(&params, &["id", "threadId", "thread_id"])?;
                self.send_typing(&acc, tid).await?;
                Ok(json!({ "ok": true }))
            }
            "resolve" | "resolve_pending" => {
                let acc = self.resolve_account(&params).await?;
                let tid = req_param_str(&params, &["id", "threadId", "thread_id"])?;
                self.store.resolve_pending(&acc.account_key, tid).await?;
                let conv = self.get_conversation(&acc, tid, 100, false).await?;
                serde_json::to_value(conv).map_err(|_| HubError::internal())
            }
            "catalog" => {
                let acc = self.resolve_account(&params).await?;
                let tid = req_param_str(&params, &["id", "threadId", "thread_id"])?;
                let kind = req_param_str(&params, &["kind"])?;
                let thread = self
                    .store
                    .get_thread(&acc.account_key, tid)
                    .await?
                    .ok_or_else(|| HubError::not_found("Không tìm thấy hội thoại."))?;
                let items = self.client.catalog(&acc, &thread, kind).await?;
                Ok(json!({ "items": items }))
            }
            "manage" => {
                let acc = self.resolve_account(&params).await?;
                let tid = req_param_str(&params, &["id", "threadId", "thread_id"])?;
                let action = req_param_str(&params, &["action"])?;
                let mut thread = self
                    .store
                    .get_thread(&acc.account_key, tid)
                    .await?
                    .ok_or_else(|| HubError::not_found("Không tìm thấy hội thoại."))?;

                match action {
                    "read" | "unread" => {
                        if !acc.is_sandbox() {
                            self.client
                                .thread_op(&acc, &thread, action, &json!({}))
                                .await?;
                        }
                        thread.unread = action == "unread";
                        self.store.upsert_thread(&acc.account_key, &thread).await?;
                    }
                    "add" | "remove" => {
                        let tag = req_param_str(&params, &["tag", "tagId", "tag_id"])?;
                        if !acc.is_sandbox() {
                            self.client
                                .thread_op(
                                    &acc,
                                    &thread,
                                    "tags",
                                    &json!({ "action": action, "tag_id": tag }),
                                )
                                .await?;
                        }
                    }
                    "assign" => {
                        let staff = params
                            .get("staff")
                            .and_then(Value::as_array)
                            .ok_or_else(|| HubError::invalid("Thiếu danh sách nhân viên phụ trách."))?;
                        if !acc.is_sandbox() {
                            self.client
                                .thread_op(&acc, &thread, "assign", &json!({ "assignee_ids": staff }))
                                .await?;
                        }
                    }
                    _ => return Err(HubError::invalid("Thao tác quản lý hội thoại không hợp lệ.")),
                }
                let threads = self.store.list_threads(&acc.account_key, 100).await?;
                Ok(json!({ "threads": threads }))
            }
            "sandbox.ensure" | "ensure_sandbox_thread" => {
                let tid = param_str(&params, &["threadId", "thread_id", "id"]);
                let name = param_str(&params, &["customerName", "customer_name", "name"]);
                let cid = param_str(&params, &["customerId", "customer_id", "peer"]);
                let thread = self.ensure_sandbox_thread(tid, name, cid).await?;
                Ok(serde_json::to_value(thread).unwrap_or_else(|_| json!({})))
            }
            "sandbox.inbound" | "simulate_inbound" => {
                let req: SandboxInboundReq = serde_json::from_value(params)
                    .map_err(|_| HubError::invalid("Tham số simulate_inbound không hợp lệ."))?;
                let resp = self.simulate_inbound(&req).await?;
                Ok(serde_json::to_value(resp).unwrap_or_else(|_| json!({})))
            }
            "contact_names" => {
                let acc = self.resolve_account(&params).await?;
                let ids: Vec<String> = params
                    .get("userIds")
                    .or_else(|| params.get("user_ids"))
                    .or_else(|| params.get("ids"))
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let names = self.store.contact_names(&acc.account_key, &ids).await?;
                Ok(serde_json::to_value(names).unwrap_or_else(|_| json!({})))
            }
            "status" => {
                let cfg = self.load_pancake_config().await?;
                let saved = cfg
                    .as_ref()
                    .and_then(|c| c.secret.as_deref())
                    .is_some_and(|s| !s.trim().is_empty());
                let checked_at = if saved {
                    cfg.as_ref()
                        .and_then(|c| c.extra.get("checkedAt"))
                        .and_then(Value::as_i64)
                } else {
                    None
                };
                Ok(json!({
                    "ok": true,
                    "pancakeUser": {
                        "saved": saved,
                        "checkedAt": checked_at,
                    }
                }))
            }
            "page_list" | "pageList" => {
                let existing_cfg = self.load_pancake_config().await?;
                let provided = param_str(&params, &["token", "accessToken", "access_token"]);
                let remember = param_bool(&params, &["remember"]).unwrap_or(false);

                let (user_token, used_saved) = match provided {
                    Some(tok) => (tok.to_string(), false),
                    None => {
                        let saved = existing_cfg
                            .as_ref()
                            .and_then(|c| c.secret.as_deref())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .ok_or_else(|| {
                                HubError::invalid(
                                    "Chưa có User Access Token của Pancake. Vui lòng nhập token để tải danh sách Trang.",
                                )
                            })?;
                        (saved.to_string(), true)
                    }
                };

                let pages = self.client.list_user_pages(&user_token).await?;
                let now = now_ms();
                {
                    let mut cache = self.page_cache.write().await;
                    *cache = Some(CachedPageList {
                        user_token: user_token.clone(),
                        pages: pages.clone(),
                        fetched_at: now,
                    });
                }

                if remember || used_saved {
                    let mut extra = existing_cfg
                        .as_ref()
                        .map(|c| c.extra.clone())
                        .filter(Value::is_object)
                        .unwrap_or_else(|| json!({}));
                    if let Some(map) = extra.as_object_mut() {
                        map.insert("checkedAt".to_string(), json!(now));
                    }
                    let cfg = ProviderConfig {
                        provider: HubProvider::Pancake,
                        id: existing_cfg
                            .as_ref()
                            .map(|c| c.id.clone())
                            .filter(|s| !s.is_empty() && s != "cleared")
                            .unwrap_or_else(|| PANCAKE_USER_CONFIG_ID.to_string()),
                        origin: existing_cfg
                            .as_ref()
                            .map(|c| c.origin.clone())
                            .unwrap_or_default(),
                        auth_url: existing_cfg
                            .as_ref()
                            .map(|c| c.auth_url.clone())
                            .unwrap_or_default(),
                        secret: Some(user_token),
                        verify: existing_cfg.as_ref().and_then(|c| c.verify.clone()),
                        extra,
                    };
                    self.store.upsert_config(&cfg).await?;
                }

                let items: Vec<Value> = pages
                    .iter()
                    .map(|p| {
                        json!({
                            "id": p.id,
                            "name": p.name,
                            "available": p.available,
                        })
                    })
                    .collect();
                Ok(json!({ "pages": items }))
            }
            "forgetPancakeUser" => {
                if param_bool(&params, &["confirm"]) == Some(false) {
                    return Err(HubError::invalid(
                        "Cần xác nhận để xóa User Access Token đã lưu.",
                    ));
                }
                {
                    let mut cache = self.page_cache.write().await;
                    *cache = None;
                }
                if let Some(existing) = self.load_pancake_config().await? {
                    let mut extra = if existing.extra.is_object() {
                        existing.extra
                    } else {
                        json!({})
                    };
                    if let Some(map) = extra.as_object_mut() {
                        map.remove("checkedAt");
                    }
                    // `HubStore::upsert_config` keeps `secret_box` when `app_id` is unchanged,
                    // so alternating `id` guarantees `secret_box` is cleared to NULL.
                    let next_id = if existing.id.is_empty() {
                        "cleared".to_string()
                    } else {
                        String::new()
                    };
                    let cleared = ProviderConfig {
                        provider: HubProvider::Pancake,
                        id: next_id,
                        origin: existing.origin,
                        auth_url: existing.auth_url,
                        secret: None,
                        verify: existing.verify,
                        extra,
                    };
                    self.store.upsert_config(&cleared).await?;
                }
                Ok(json!({ "ok": true }))
            }
            "pickPage" => {
                let id = req_param_str(&params, &["id", "pageId", "page_id"])?;
                let confirm = param_str(&params, &["confirm"]);

                let now = now_ms();
                let cached = {
                    let guard = self.page_cache.read().await;
                    guard
                        .as_ref()
                        .filter(|c| now >= c.fetched_at && now - c.fetched_at <= PAGE_CACHE_TTL_MS)
                        .cloned()
                };
                let entry = match cached {
                    Some(c) => c,
                    None => {
                        let saved_token = self
                            .load_pancake_config()
                            .await?
                            .and_then(|c| c.secret)
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .ok_or_else(|| {
                                HubError::conflict(
                                    "EXPIRED",
                                    "Danh sách Trang đã hết hạn. Vui lòng tải lại để chọn.",
                                )
                            })?;
                        let pages = self.client.list_user_pages(&saved_token).await?;
                        let refreshed = CachedPageList {
                            user_token: saved_token,
                            pages,
                            fetched_at: now_ms(),
                        };
                        let mut guard = self.page_cache.write().await;
                        *guard = Some(refreshed.clone());
                        refreshed
                    }
                };

                let page = entry
                    .pages
                    .iter()
                    .find(|p| p.id == id)
                    .ok_or_else(|| {
                        HubError::not_found("Không tìm thấy Trang đã chọn trong danh sách.")
                    })?;

                let page_token = match page
                    .access_token
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(tok) => tok.to_string(),
                    None => {
                        let expected = format!("generate:{id}");
                        if confirm != Some(expected.as_str()) {
                            return Err(HubError::conflict(
                                "CONFIRM",
                                "Trang này chưa có Page Access Token. Vui lòng xác nhận cấp lại token trước khi kết nối.",
                            ));
                        }
                        let generated = self
                            .client
                            .generate_page_token(&entry.user_token, id)
                            .await?;
                        {
                            let mut guard = self.page_cache.write().await;
                            if let Some(ref mut current) = *guard {
                                if let Some(item) = current.pages.iter_mut().find(|p| p.id == id) {
                                    item.access_token = Some(generated.clone());
                                    item.available = true;
                                }
                            }
                        }
                        generated
                    }
                };

                let key = account_key(HubProvider::Pancake, id);
                let ch = channel_name(ConnectorKind::Pancake, id);
                let acc = StoredAccount {
                    account_key: key.clone(),
                    provider: HubProvider::Pancake,
                    id: id.to_string(),
                    connector: ConnectorKind::Pancake,
                    channel_name: ch,
                    name: page.name.clone(),
                    alias: None,
                    token: Some(page_token),
                    refresh: None,
                    expires_at: None,
                    enabled: true,
                    require_role: true,
                    connected_at: now_ms(),
                    meta: json!({}),
                };
                self.store.upsert_account(&acc).await?;
                Ok(json!({ "ok": true, "k": key }))
            }
            "generate_page_token" => {
                let token = req_param_str(&params, &["token", "accessToken", "access_token"])?;
                let page_id = req_param_str(&params, &["pageId", "page_id", "id"])?;
                let page_token = self.client.generate_page_token(token, page_id).await?;
                Ok(json!({ "pageAccessToken": page_token }))
            }
            _ => Err(HubError::new(
                400,
                "METHOD",
                format!("Phương thức Pancake RPC không được hỗ trợ: {method}"),
            )),
        }
    }

    async fn load_pancake_config(&self) -> HubResult<Option<ProviderConfig>> {
        let configs = self.store.list_configs().await?;
        Ok(configs
            .into_iter()
            .find(|cfg| cfg.provider == HubProvider::Pancake))
    }

    async fn resolve_account_by_key(&self, key: &str) -> HubResult<StoredAccount> {
        if key == hub_proto::SANDBOX_ACCOUNT_KEY {
            return sandbox::ensure_sandbox_account(&self.store).await;
        }
        self.store
            .get_account(key)
            .await?
            .ok_or_else(|| HubError::not_found("Không tìm thấy tài khoản."))
    }

    async fn resolve_account(&self, params: &Value) -> HubResult<StoredAccount> {
        if let Some(key) = param_str(params, &["accountKey", "account_key", "k"]) {
            return self.resolve_account_by_key(key).await;
        }
        if let Some(channel) = param_str(params, &["channel", "channelName", "channel_name"]) {
            if channel == hub_proto::SANDBOX_CHANNEL {
                return sandbox::ensure_sandbox_account(&self.store).await;
            }
            return self
                .store
                .get_account_by_channel(channel)
                .await?
                .ok_or_else(|| HubError::not_found("Không tìm thấy kênh đã chọn."));
        }
        Err(HubError::invalid("Thiếu accountKey hoặc channel."))
    }

    async fn acquire_send_slot(
        &self,
        account: &StoredAccount,
        thread_id: &str,
        text: &str,
        request_id: Option<&str>,
        at: i64,
    ) -> HubResult<()> {
        if let Some(req_id) = request_id.filter(|s| !s.trim().is_empty()) {
            match self
                .store
                .begin_attempt(req_id, &account.account_key, thread_id, text, at)
                .await?
            {
                AttemptStart::Started => Ok(()),
                AttemptStart::Duplicate => {
                    Err(HubError::conflict("DUPLICATE", "Yêu cầu đã được xử lý."))
                }
                AttemptStart::Pending => Err(HubError::unknown_outcome()),
            }
        } else {
            if self
                .store
                .pending_attempt(&account.account_key, thread_id)
                .await?
                .is_some()
            {
                return Err(HubError::unknown_outcome());
            }
            Ok(())
        }
    }

    async fn finish_if_present(&self, request_id: Option<&str>, outcome: AttemptOutcome) {
        if let Some(req_id) = request_id.filter(|s| !s.trim().is_empty()) {
            if let Err(err) = self.store.finish_attempt(req_id, outcome).await {
                tracing::error!(%err, request_id = req_id, "failed to finish attempt");
            }
        }
    }

    async fn check_inbox_window(
        &self,
        account: &StoredAccount,
        thread_id: &str,
        now: i64,
    ) -> HubResult<()> {
        let stats = self
            .store
            .window_stats(&account.account_key, thread_id)
            .await?;
        let Some(last) = stats.last_inbound else {
            return Ok(());
        };
        let hours = reply_window_hours(account);
        if last > now || now - last >= hours * 3_600_000 {
            return Err(HubError::new(
                422,
                "WINDOW",
                format!("Đã quá thời hạn trả lời {hours} giờ kể từ tin nhắn cuối của khách."),
            ));
        }
        if sub_channel(account) == SubChannel::Tiktok && stats.sent_since >= 10 {
            return Err(HubError::new(
                422,
                "WINDOW",
                "Đã đạt giới hạn 10 tin nhắn liên tiếp của TikTok trong khung 48 giờ.",
            ));
        }
        Ok(())
    }

    async fn resolve_media_input(
        &self,
        account: &StoredAccount,
        media_ref: &str,
    ) -> HubResult<(String, String, Vec<u8>)> {
        let trimmed = media_ref.trim();
        if let Some(raw_uuid) = trimmed.strip_prefix("blob:") {
            let uuid = Uuid::parse_str(raw_uuid.trim())
                .map_err(|_| HubError::not_found("Mã tệp media_ref không hợp lệ."))?;
            let Some((owner_key, mime, bytes)) = self.store.get_media(uuid).await? else {
                return Err(HubError::not_found("Không tìm thấy tệp ảnh trong kho lưu trữ."));
            };
            if owner_key != account.account_key {
                return Err(HubError::new(
                    403,
                    "ACCOUNT",
                    "Tệp ảnh không thuộc tài khoản hiện tại.",
                ));
            }
            return Ok((format!("blob:{uuid}"), mime, bytes));
        }

        let (mime, bytes) = decode_and_validate_photo(trimmed, None)?;
        let uuid = self
            .store
            .put_media(&account.account_key, mime, &bytes)
            .await?;
        Ok((format!("blob:{uuid}"), mime.to_string(), bytes))
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_media_only(
        &self,
        account: &StoredAccount,
        thread_id: &str,
        media_ref: &str,
        mime: &str,
        bytes: &[u8],
        label: Option<&str>,
        request_id: Option<&str>,
    ) -> HubResult<SendOutcome> {
        let now = now_ms();
        self.acquire_send_slot(account, thread_id, "[Ảnh]", request_id, now)
            .await?;

        if account.is_sandbox() {
            let msg_id = format!("sb-img-{}", Uuid::new_v4().simple());
            let saved = match sandbox::record_sandbox_outbound(
                &self.store,
                account,
                thread_id,
                msg_id,
                request_id.map(str::to_string),
                label.map(str::to_string),
                vec![media_ref.to_string()],
                None,
                now,
                None,
            )
            .await
            {
                Ok(id) => id,
                Err(err) => {
                    self.finish_if_present(request_id, AttemptOutcome::Rejected)
                        .await;
                    return Err(err);
                }
            };
            self.finish_if_present(request_id, AttemptOutcome::Sent)
                .await;
            return Ok(SendOutcome {
                platform_message_id: Some(saved),
            });
        }

        let mut thread = match self
            .store
            .get_thread(&account.account_key, thread_id)
            .await
        {
            Ok(Some(t)) => t,
            Ok(None) => {
                self.finish_if_present(request_id, AttemptOutcome::Rejected)
                    .await;
                return Err(HubError::not_found("Không tìm thấy hội thoại."));
            }
            Err(err) => {
                self.finish_if_present(request_id, AttemptOutcome::Rejected)
                    .await;
                return Err(HubError::from(err));
            }
        };

        if let Err(err) = self.check_inbox_window(account, thread_id, now).await {
            self.finish_if_present(request_id, AttemptOutcome::Rejected)
                .await;
            return Err(err);
        }

        let content_id = match self.client.upload_photo(account, mime, bytes).await {
            Ok(id) => id,
            Err(err) => {
                self.finish_if_present(request_id, AttemptOutcome::Rejected)
                    .await;
                return Err(err.into_hub_error());
            }
        };

        let payload = json!({
            "action": "reply_inbox",
            "content_ids": [content_id],
        });

        match self.client.post_message(account, &thread, &payload).await {
            Ok(platform_id) => {
                let sent_at = now_ms();
                let msg = PemaHubMessage {
                    id: platform_id.clone(),
                    client_id: request_id.map(str::to_string),
                    direction: Direction::Out,
                    at: sent_at,
                    text: label.map(str::to_string),
                    images: vec![media_ref.to_string()],
                    can_reply: false,
                    can_private: false,
                    private_sent: false,
                    removed: false,
                    comment_id: None,
                    sender: Some(account.id.clone()),
                    sender_name: Some(account.name.clone()),
                    parent: None,
                };
                self.store
                    .upsert_message(
                        &account.account_key,
                        thread_id,
                        &msg,
                        Some(&account.id),
                        Some(&account.name),
                        None,
                    )
                    .await?;
                thread.at = thread.at.max(sent_at);
                thread.snippet = Some(truncate_chars(label.unwrap_or("[Ảnh]"), 140));
                thread.unread = false;
                self.store
                    .upsert_thread(&account.account_key, &thread)
                    .await?;
                self.finish_if_present(request_id, AttemptOutcome::Sent)
                    .await;
                Ok(SendOutcome {
                    platform_message_id: Some(platform_id),
                })
            }
            Err(ApiError::Rejected(err)) => {
                self.finish_if_present(request_id, AttemptOutcome::Rejected)
                    .await;
                Err(err)
            }
            Err(ApiError::Unknown(err)) => {
                self.finish_if_present(request_id, AttemptOutcome::Unknown)
                    .await;
                Err(err)
            }
        }
    }
}

fn param_str<'a>(params: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|k| params.get(*k).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn req_param_str<'a>(params: &'a Value, keys: &[&str]) -> HubResult<&'a str> {
    param_str(params, keys).ok_or_else(|| {
        HubError::invalid(format!(
            "Thiếu tham số bắt buộc: {}.",
            keys.first().copied().unwrap_or("param")
        ))
    })
}

fn param_i64(params: &Value, keys: &[&str]) -> Option<i64> {
    keys.iter()
        .find_map(|k| params.get(*k).and_then(Value::as_i64))
}

fn param_bool(params: &Value, keys: &[&str]) -> Option<bool> {
    keys.iter()
        .find_map(|k| params.get(*k).and_then(Value::as_bool))
}
