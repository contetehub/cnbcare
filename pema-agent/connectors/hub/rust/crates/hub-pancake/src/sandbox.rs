use std::collections::BTreeMap;

use hub_proto::{
    now_ms, ConnectorKind, Direction, HubError, HubProvider, HubResult, InboundEvent,
    PemaHubMessage, PemaHubThread, MAX_ID_CHARS, SANDBOX_ACCOUNT_KEY, SANDBOX_CHANNEL,
    SANDBOX_NAME, SANDBOX_PAGE_ID,
};
use hub_store::{HookEvent, HubStore, StoredAccount};
use serde_json::json;
use uuid::Uuid;

use crate::normalize::truncate_chars;
use crate::photo::decode_and_validate_photo;
use crate::{SandboxInboundReq, SandboxInboundResp};

const DEFAULT_SANDBOX_CUSTOMER_NAME: &str = "Khách FB Sandbox";

pub(crate) fn build_sandbox_account() -> StoredAccount {
    StoredAccount {
        account_key: SANDBOX_ACCOUNT_KEY.to_string(),
        provider: HubProvider::Facebook,
        id: SANDBOX_PAGE_ID.to_string(),
        connector: ConnectorKind::Pancake,
        channel_name: SANDBOX_CHANNEL.to_string(),
        name: SANDBOX_NAME.to_string(),
        alias: None,
        token: None,
        refresh: None,
        expires_at: None,
        enabled: true,
        require_role: false,
        connected_at: now_ms(),
        meta: json!({ "sandbox": true }),
    }
}

pub(crate) async fn ensure_sandbox_account(store: &HubStore) -> HubResult<StoredAccount> {
    if let Some(existing) = store.get_account(SANDBOX_ACCOUNT_KEY).await? {
        return Ok(existing);
    }
    let acc = build_sandbox_account();
    store.upsert_account(&acc).await?;
    Ok(acc)
}

pub(crate) async fn ensure_sandbox_thread(
    store: &HubStore,
    thread_id: Option<&str>,
    customer_name: Option<&str>,
    customer_id: Option<&str>,
) -> HubResult<PemaHubThread> {
    ensure_sandbox_account(store).await?;

    let tid = match thread_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => {
            if id.contains('\0') || id.chars().count() > MAX_ID_CHARS {
                return Err(HubError::invalid("Mã hội thoại sandbox không hợp lệ."));
            }
            id.to_string()
        }
        None => format!("sb-{}", Uuid::new_v4().simple()),
    };

    let clean_name = customer_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 200));
    let clean_peer = customer_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, MAX_ID_CHARS));

    let thread = if let Some(mut existing) = store.get_thread(SANDBOX_ACCOUNT_KEY, &tid).await? {
        if let Some(name) = clean_name {
            existing.name = name;
        }
        if let Some(peer) = clean_peer {
            existing.peer = Some(peer);
        }
        existing
    } else {
        PemaHubThread {
            id: tid.clone(),
            name: clean_name.unwrap_or_else(|| DEFAULT_SANDBOX_CUSTOMER_NAME.to_string()),
            peer: Some(clean_peer.unwrap_or_else(|| format!("peer-{tid}"))),
            at: now_ms(),
            snippet: None,
            unread: false,
            comment: false,
            livestream: false,
            post: None,
            tags: Vec::new(),
            remote: None,
        }
    };

    store.upsert_thread(SANDBOX_ACCOUNT_KEY, &thread).await?;
    Ok(thread)
}

pub(crate) async fn simulate_inbound(
    store: &HubStore,
    req: &SandboxInboundReq,
) -> HubResult<SandboxInboundResp> {
    let text = req.text.trim();
    if text.is_empty() && req.images.is_empty() {
        return Err(HubError::invalid("Tin nhắn giả lập cần có chữ hoặc ảnh."));
    }

    let mut thread = ensure_sandbox_thread(
        store,
        req.thread_id.as_deref(),
        req.customer_name.as_deref(),
        req.customer_id.as_deref(),
    )
    .await?;

    let mut stored_images = Vec::with_capacity(req.images.len());
    for raw in req.images.iter().take(30) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("blob:") || trimmed.starts_with("https://") {
            stored_images.push(trimmed.to_string());
        } else {
            let (mime, bytes) = decode_and_validate_photo(trimmed, None)?;
            let uuid = store.put_media(SANDBOX_ACCOUNT_KEY, mime, &bytes).await?;
            stored_images.push(format!("blob:{uuid}"));
        }
    }

    let now = now_ms();
    let message_id = format!("sb-in-{}", Uuid::new_v4().simple());
    let peer_id = thread
        .peer
        .clone()
        .unwrap_or_else(|| format!("peer-{}", thread.id));
    let snippet_source = if !text.is_empty() { text } else { "[Ảnh]" };

    let msg = PemaHubMessage {
        id: message_id.clone(),
        client_id: None,
        direction: Direction::In,
        at: now,
        text: if text.is_empty() {
            None
        } else {
            Some(text.to_string())
        },
        images: stored_images,
        can_reply: false,
        can_private: false,
        private_sent: false,
        removed: false,
        comment_id: None,
        sender: Some(peer_id.clone()),
        sender_name: Some(thread.name.clone()),
        parent: None,
    };

    store
        .upsert_message(
            SANDBOX_ACCOUNT_KEY,
            &thread.id,
            &msg,
            Some(&peer_id),
            Some(&thread.name),
            None,
        )
        .await?;

    thread.at = thread.at.max(now);
    thread.snippet = Some(truncate_chars(snippet_source, 140));
    thread.unread = true;
    store.upsert_thread(SANDBOX_ACCOUNT_KEY, &thread).await?;

    let mut metadata = BTreeMap::new();
    metadata.insert("account_key".to_string(), SANDBOX_ACCOUNT_KEY.to_string());
    metadata.insert("page_id".to_string(), SANDBOX_PAGE_ID.to_string());
    metadata.insert("sender_name".to_string(), thread.name.clone());
    metadata.insert("sandbox".to_string(), "1".to_string());

    let event = HookEvent::Inbound(InboundEvent {
        conversation_id: thread.id.clone(),
        user_id: peer_id,
        message_id: message_id.clone(),
        text: snippet_source.to_string(),
        metadata,
    });
    let queued = store
        .enqueue_hook(ConnectorKind::Pancake, SANDBOX_CHANNEL, &message_id, &event)
        .await?;

    Ok(SandboxInboundResp {
        ok: true,
        account_key: SANDBOX_ACCOUNT_KEY.to_string(),
        thread_id: thread.id,
        message_id,
        queued,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn record_sandbox_outbound(
    store: &HubStore,
    account: &StoredAccount,
    thread_id: &str,
    msg_id: String,
    client_id: Option<String>,
    text: Option<String>,
    images: Vec<String>,
    parent: Option<String>,
    at: i64,
    user_id: Option<&str>,
) -> HubResult<String> {
    let mut thread = ensure_sandbox_thread(store, Some(thread_id), None, user_id).await?;
    let snippet_source = text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("[Ảnh]");

    let msg = PemaHubMessage {
        id: msg_id.clone(),
        client_id,
        direction: Direction::Out,
        at,
        text: text.clone(),
        images,
        can_reply: false,
        can_private: false,
        private_sent: false,
        removed: false,
        comment_id: None,
        sender: Some(account.id.clone()),
        sender_name: Some(account.name.clone()),
        parent: parent.clone(),
    };

    store
        .upsert_message(
            &account.account_key,
            &thread.id,
            &msg,
            Some(&account.id),
            Some(&account.name),
            parent.as_deref(),
        )
        .await?;

    thread.at = thread.at.max(at);
    thread.snippet = Some(truncate_chars(snippet_source, 140));
    thread.unread = false;
    store.upsert_thread(&account.account_key, &thread).await?;

    Ok(msg_id)
}
