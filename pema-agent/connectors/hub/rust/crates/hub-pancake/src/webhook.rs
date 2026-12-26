use std::collections::BTreeMap;

use hmac::{Hmac, Mac};
use hub_proto::{
    ConnectorKind, Direction, HubError, HubProvider, HubResult, InboundEvent, ObservedEvent,
    ObservedOrigin, PemaHubMessage, PemaHubThread,
};
use hub_store::{HookEvent, HubStore, ProviderConfig, StoredAccount};
use serde_json::{json, Value};
use sha2::Sha256;

use crate::normalize::{
    extract_photos, format_iso_utc, normalize_pancake_message, normalize_pancake_thread,
    pancake_id, parse_timestamp_ms, truncate_chars,
};

type HmacSha256 = Hmac<Sha256>;

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim())
        .filter(|v| !v.is_empty())
}

fn verify_hmac_sha256(key: &str, body: &[u8], signature: &str) -> bool {
    let hex_part = signature
        .strip_prefix("sha256=")
        .or_else(|| signature.strip_prefix("SHA256="))
        .unwrap_or(signature)
        .trim();
    let Ok(sig_bytes) = hex::decode(hex_part) else {
        return false;
    };
    let Ok(mut mac) = HmacSha256::new_from_slice(key.as_bytes()) else {
        return false;
    };
    mac.update(body);
    mac.verify_slice(&sig_bytes).is_ok()
}

fn verify_webhook_auth(
    configs: &[ProviderConfig],
    secret: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> HubResult<()> {
    let relevant: Vec<&ProviderConfig> = configs
        .iter()
        .filter(|c| matches!(c.provider, HubProvider::Pancake | HubProvider::Facebook))
        .collect();

    let mut verify_tokens = Vec::new();
    let mut signing_secrets = Vec::new();
    for cfg in &relevant {
        if let Some(v) = cfg.verify.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            verify_tokens.push(v);
        }
        if let Some(s) = cfg.secret.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            signing_secrets.push(s);
            verify_tokens.push(s);
        }
    }

    if verify_tokens.is_empty() && signing_secrets.is_empty() {
        return Err(HubError::new(
            403,
            "SIGNATURE",
            "Chưa cấu hình khóa xác thực webhook Pancake/Facebook.",
        ));
    }

    let supplied_secret = if !secret.trim().is_empty() {
        Some(secret.trim())
    } else {
        header_value(headers, "x-webhook-secret")
            .or_else(|| header_value(headers, "x-pancake-secret"))
            .or_else(|| header_value(headers, "x-verify-token"))
    };

    if let Some(supplied) = supplied_secret {
        if verify_tokens
            .iter()
            .any(|expected| constant_time_eq(supplied.as_bytes(), expected.as_bytes()))
        {
            return Ok(());
        }
    }

    if let Some(sig) = header_value(headers, "x-hub-signature-256")
        .or_else(|| header_value(headers, "x-pancake-signature"))
    {
        if signing_secrets
            .iter()
            .any(|key| verify_hmac_sha256(key, body, sig))
        {
            return Ok(());
        }
    }

    Err(HubError::new(
        403,
        "SIGNATURE",
        "Sai khóa xác thực hoặc chữ ký webhook.",
    ))
}

fn find_account_by_page<'a>(
    accounts: &'a [StoredAccount],
    page_id: &str,
) -> Option<&'a StoredAccount> {
    accounts
        .iter()
        .find(|a| a.enabled && a.provider == HubProvider::Pancake && a.id == page_id)
        .or_else(|| {
            accounts
                .iter()
                .find(|a| a.enabled && a.provider == HubProvider::Facebook && a.id == page_id)
        })
}

fn merge_thread(existing: Option<PemaHubThread>, incoming: PemaHubThread) -> PemaHubThread {
    let Some(mut prev) = existing else {
        return incoming;
    };
    if !incoming.name.is_empty() {
        prev.name = incoming.name;
    }
    if incoming.peer.is_some() {
        prev.peer = incoming.peer;
    }
    prev.at = prev.at.max(incoming.at);
    if incoming.snippet.is_some() {
        prev.snippet = incoming.snippet;
    }
    prev.unread = incoming.unread;
    prev.comment = prev.comment || incoming.comment;
    prev.livestream = prev.livestream || incoming.livestream;
    if incoming.post.is_some() {
        prev.post = incoming.post;
    }
    if !incoming.tags.is_empty() {
        prev.tags = incoming.tags;
    }
    if incoming.remote.is_some() {
        prev.remote = incoming.remote;
    }
    prev
}

async fn persist_and_enqueue(
    store: &HubStore,
    account: &StoredAccount,
    incoming_thread: PemaHubThread,
    msg: PemaHubMessage,
) -> HubResult<bool> {
    let existing = store
        .get_thread(&account.account_key, &incoming_thread.id)
        .await?;
    let mut thread = merge_thread(existing, incoming_thread);
    let snippet_src = msg
        .text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| if !msg.images.is_empty() { Some("[Ảnh]") } else { None });
    if let Some(src) = snippet_src {
        thread.snippet = Some(truncate_chars(src, 140));
    }
    thread.at = thread.at.max(msg.at);
    if msg.direction == Direction::In {
        thread.unread = true;
    } else {
        thread.unread = false;
    }

    store.upsert_thread(&account.account_key, &thread).await?;
    store
        .upsert_message(
            &account.account_key,
            &thread.id,
            &msg,
            msg.sender.as_deref(),
            msg.sender_name.as_deref(),
            msg.parent.as_deref(),
        )
        .await?;

    let event_text = msg
        .text
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if !msg.images.is_empty() {
                "[Ảnh]".to_string()
            } else {
                String::new()
            }
        });
    if event_text.is_empty() || msg.removed {
        return Ok(false);
    }

    let mut metadata = BTreeMap::new();
    metadata.insert("account_key".to_string(), account.account_key.clone());
    metadata.insert("page_id".to_string(), account.id.clone());
    if let Some(ref name) = msg.sender_name {
        if !name.is_empty() {
            metadata.insert("sender_name".to_string(), name.clone());
        }
    }
    if thread.comment {
        metadata.insert("thread_type".to_string(), "comment".to_string());
    }
    if let Some(ref cid) = msg.comment_id {
        metadata.insert("comment_id".to_string(), cid.clone());
    }
    if let Some(ref post_id) = thread.post {
        metadata.insert("post_id".to_string(), post_id.clone());
    }

    let hook = match msg.direction {
        Direction::In => HookEvent::Inbound(InboundEvent {
            conversation_id: thread.id.clone(),
            user_id: msg
                .sender
                .clone()
                .or_else(|| thread.peer.clone())
                .unwrap_or_else(|| thread.id.clone()),
            message_id: msg.id.clone(),
            text: event_text,
            metadata,
        }),
        Direction::Out => HookEvent::Observed(ObservedEvent {
            conversation_id: thread.id.clone(),
            sender_id: msg.sender.clone().unwrap_or_else(|| account.id.clone()),
            message_id: msg.id.clone(),
            text: event_text,
            origin: ObservedOrigin::Own,
            is_group: false,
            sender_name: msg
                .sender_name
                .clone()
                .unwrap_or_else(|| account.name.clone()),
            user_id: thread.peer.clone().unwrap_or_else(|| thread.id.clone()),
            answered: true,
            at: format_iso_utc(msg.at),
            metadata,
        }),
    };

    let queued = store
        .enqueue_hook(ConnectorKind::Pancake, &account.channel_name, &msg.id, &hook)
        .await?;
    Ok(queued)
}

async fn ingest_facebook_page_webhook(
    store: &HubStore,
    accounts: &[StoredAccount],
    payload: &Value,
) -> HubResult<(usize, usize, usize)> {
    let mut processed = 0usize;
    let mut queued = 0usize;
    let mut ignored = 0usize;

    for entry in payload
        .get("entry")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(page_id) = pancake_id(entry.get("id")) else {
            ignored += 1;
            continue;
        };
        let Some(account) = find_account_by_page(accounts, &page_id) else {
            ignored += 1;
            continue;
        };
        for item in entry
            .get("messaging")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(msg_obj) = item.get("message").and_then(Value::as_object) else {
                continue;
            };
            let is_out = msg_obj.get("is_echo").and_then(Value::as_bool) == Some(true);
            let sender = item.get("sender").and_then(|s| pancake_id(s.get("id")));
            let recipient = item.get("recipient").and_then(|r| pancake_id(r.get("id")));
            let expected_page = if is_out { &sender } else { &recipient };
            if expected_page.as_deref() != Some(page_id.as_str()) {
                ignored += 1;
                continue;
            }
            let Some(peer) = (if is_out { recipient } else { sender }) else {
                ignored += 1;
                continue;
            };
            let Some(mid) = pancake_id(msg_obj.get("mid")) else {
                ignored += 1;
                continue;
            };
            let at = parse_timestamp_ms(item.get("timestamp"));
            let text = msg_obj
                .get("text")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let images = extract_photos(msg_obj.get("attachments"));

            let thread = PemaHubThread {
                id: peer.clone(),
                name: String::new(),
                peer: Some(peer.clone()),
                at,
                snippet: text.as_deref().map(|s| truncate_chars(s, 140)),
                unread: !is_out,
                comment: false,
                livestream: false,
                post: None,
                tags: Vec::new(),
                remote: None,
            };
            let msg = PemaHubMessage {
                id: mid,
                client_id: None,
                direction: if is_out {
                    Direction::Out
                } else {
                    Direction::In
                },
                at,
                text,
                images,
                can_reply: false,
                can_private: false,
                private_sent: false,
                removed: false,
                comment_id: None,
                sender: Some(if is_out { account.id.clone() } else { peer }),
                sender_name: if is_out {
                    Some(account.name.clone())
                } else {
                    None
                },
                parent: None,
            };
            processed += 1;
            if persist_and_enqueue(store, account, thread, msg).await? {
                queued += 1;
            }
        }
    }

    Ok((processed, queued, ignored))
}

async fn ingest_pancake_event(
    store: &HubStore,
    accounts: &[StoredAccount],
    event: &Value,
) -> HubResult<(usize, usize, usize)> {
    let data = event
        .get("data")
        .filter(|v| v.is_object())
        .unwrap_or(event);
    let conv_val = data.get("conversation").filter(|v| v.is_object());
    let msg_val = data.get("message").filter(|v| v.is_object());
    let msgs_arr = data.get("messages").and_then(Value::as_array);

    let page_id = pancake_id(data.get("page_id"))
        .or_else(|| conv_val.and_then(|c| pancake_id(c.get("page_id"))))
        .or_else(|| msg_val.and_then(|m| pancake_id(m.get("page_id"))))
        .or_else(|| {
            msgs_arr
                .and_then(|a| a.first())
                .and_then(|m| pancake_id(m.get("page_id")))
        });
    let Some(page_id) = page_id else {
        return Ok((0, 0, 1));
    };
    let Some(account) = find_account_by_page(accounts, &page_id) else {
        return Ok((0, 0, 1));
    };

    let mut message_values: Vec<&Value> = Vec::new();
    if let Some(m) = msg_val {
        message_values.push(m);
    }
    if let Some(arr) = msgs_arr {
        for m in arr {
            if m.is_object() {
                message_values.push(m);
            }
        }
    }
    if message_values.is_empty()
        && pancake_id(data.get("id")).is_some()
        && (data.get("conversation_id").is_some()
            || data.get("message").is_some()
            || data.get("original_message").is_some()
            || data.get("attachments").is_some())
        && conv_val.is_none()
    {
        message_values.push(data);
    }

    let base_thread = conv_val
        .and_then(|c| normalize_pancake_thread(&account.id, c))
        .or_else(|| {
            if data.get("type").is_some() && data.get("conversation_id").is_none() {
                normalize_pancake_thread(&account.id, data)
            } else {
                None
            }
        });

    if message_values.is_empty() {
        if let Some(t) = base_thread {
            let existing = store.get_thread(&account.account_key, &t.id).await?;
            let merged = merge_thread(existing, t);
            store.upsert_thread(&account.account_key, &merged).await?;
            return Ok((1, 0, 0));
        }
        return Ok((0, 0, 1));
    }

    let mut processed = 0usize;
    let mut queued = 0usize;
    let mut ignored = 0usize;

    for raw_msg in message_values {
        let thread = if let Some(ref t) = base_thread {
            t.clone()
        } else {
            let Some(remote_id) = pancake_id(raw_msg.get("conversation_id")) else {
                ignored += 1;
                continue;
            };
            let kind = raw_msg
                .get("type")
                .and_then(Value::as_str)
                .or_else(|| data.get("type").and_then(Value::as_str))
                .unwrap_or("INBOX")
                .to_ascii_uppercase();
            let livestream = matches!(kind.as_str(), "LIVESTREAM" | "COMMENT_LIVESTREAM");
            let comment = kind == "COMMENT" || kind == "COMMENTS" || livestream;
            let tid = if livestream {
                format!("live:{remote_id}")
            } else if comment {
                format!("comment:{remote_id}")
            } else {
                remote_id.clone()
            };
            let from = raw_msg.get("from").and_then(Value::as_object);
            let from_id = from.and_then(|f| pancake_id(f.get("id")));
            let from_name = from
                .and_then(|f| f.get("name"))
                .and_then(Value::as_str)
                .map(|s| truncate_chars(s.trim(), 200))
                .unwrap_or_default();
            let peer = if comment {
                remote_id.clone()
            } else {
                match from_id {
                    Some(ref fid) if fid != &account.id => fid.clone(),
                    _ => remote_id.clone(),
                }
            };
            PemaHubThread {
                id: tid,
                name: from_name,
                peer: Some(peer),
                at: parse_timestamp_ms(
                    raw_msg
                        .get("inserted_at")
                        .or_else(|| raw_msg.get("created_at")),
                ),
                snippet: None,
                unread: false,
                comment,
                livestream,
                post: pancake_id(raw_msg.get("post_id"))
                    .or_else(|| pancake_id(data.get("post_id"))),
                tags: Vec::new(),
                remote: Some(remote_id),
            }
        };

        let msg = match normalize_pancake_message(account, &thread, raw_msg) {
            Ok(m) => m,
            Err(err) => {
                tracing::debug!(code = %err.code, message = %err.message, "skipping webhook message");
                ignored += 1;
                continue;
            }
        };

        processed += 1;
        if persist_and_enqueue(store, account, thread, msg).await? {
            queued += 1;
        }
    }

    Ok((processed, queued, ignored))
}

pub(crate) async fn handle_webhook(
    store: &HubStore,
    secret: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> HubResult<Value> {
    let configs = store.list_configs().await?;
    verify_webhook_auth(&configs, secret, headers, body)?;

    let text = std::str::from_utf8(body)
        .map_err(|_| HubError::invalid("Nội dung webhook không phải UTF-8 hợp lệ."))?;
    let payload: Value = serde_json::from_str(text)
        .map_err(|_| HubError::invalid("Nội dung webhook không phải JSON hợp lệ."))?;

    let accounts = store.list_accounts(Some(ConnectorKind::Pancake)).await?;

    if payload.get("object").and_then(Value::as_str) == Some("page")
        && payload.get("entry").and_then(Value::as_array).is_some()
    {
        let (processed, queued, ignored) =
            ingest_facebook_page_webhook(store, &accounts, &payload).await?;
        return Ok(json!({
            "ok": true,
            "processed": processed,
            "queued": queued,
            "ignored": ignored,
        }));
    }

    let mut total_processed = 0usize;
    let mut total_queued = 0usize;
    let mut total_ignored = 0usize;

    if let Some(arr) = payload.as_array() {
        for item in arr {
            let (p, q, i) = ingest_pancake_event(store, &accounts, item).await?;
            total_processed += p;
            total_queued += q;
            total_ignored += i;
        }
    } else {
        let (p, q, i) = ingest_pancake_event(store, &accounts, &payload).await?;
        total_processed += p;
        total_queued += q;
        total_ignored += i;
    }

    Ok(json!({
        "ok": true,
        "processed": total_processed,
        "queued": total_queued,
        "ignored": total_ignored,
    }))
}
