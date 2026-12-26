use std::collections::BTreeMap;

use hmac::{Hmac, Mac};
use hub_proto::{
    account_key, ConnectorKind, Direction, HubError, HubProvider, HubResult, InboundEvent,
    ObservedEvent, ObservedOrigin, PemaHubThread, TOLERANCE_S,
};
use hub_store::{HookEvent, HubStore, ProviderConfig};
use serde_json::{json, Value};
use sha2::Sha256;

use crate::normalize::{
    merge_thread, normalize_comment_event, normalize_message, snippet_of, timestamp_to_iso8601,
};

type HmacSha256 = Hmac<Sha256>;

const EQ_MAC_KEY: &[u8] = b"hub-tiktok-secret-compare-v1";
const FUTURE_SKEW_MS: i64 = 300_000;

fn constant_time_eq(left: &str, right: &str) -> bool {
    let mut mac_a =
        HmacSha256::new_from_slice(EQ_MAC_KEY).expect("HMAC-SHA256 accepts any key length");
    mac_a.update(left.as_bytes());
    let tag_a = mac_a.finalize().into_bytes();

    let mut mac_b =
        HmacSha256::new_from_slice(EQ_MAC_KEY).expect("HMAC-SHA256 accepts any key length");
    mac_b.update(right.as_bytes());
    mac_b.verify_slice(&tag_a).is_ok()
}

pub fn verify_tiktok_signature(
    raw_body: &[u8],
    header_value: &str,
    app_secret: &str,
    now_s: i64,
) -> bool {
    if app_secret.is_empty() {
        return false;
    }
    let mut ts_part: Option<&str> = None;
    let mut sig_part: Option<&str> = None;
    for part in header_value.split(',') {
        let part = part.trim();
        if let Some(val) = part.strip_prefix("t=") {
            ts_part = Some(val.trim());
        } else if let Some(val) = part.strip_prefix("s=") {
            sig_part = Some(val.trim());
        }
    }
    let (Some(ts_str), Some(sig_hex)) = (ts_part, sig_part) else {
        return false;
    };
    if ts_str.len() != 10 || !ts_str.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let Ok(signed_at) = ts_str.parse::<i64>() else {
        return false;
    };
    if now_s.abs_diff(signed_at) > TOLERANCE_S.unsigned_abs() {
        return false;
    }
    if sig_hex.len() != 64 {
        return false;
    }
    let Ok(sig_bytes) = hex::decode(sig_hex) else {
        return false;
    };

    let mut mac =
        HmacSha256::new_from_slice(app_secret.as_bytes()).expect("HMAC-SHA256 accepts any key");
    mac.update(ts_str.as_bytes());
    mac.update(b".");
    mac.update(raw_body);
    mac.verify_slice(&sig_bytes).is_ok()
}

fn find_header<'a>(headers: &'a [(String, String)], names: &[&str]) -> Option<&'a str> {
    headers.iter().find_map(|(k, v)| {
        names
            .iter()
            .any(|target| k.eq_ignore_ascii_case(target))
            .then_some(v.trim())
            .filter(|v| !v.is_empty())
    })
}

fn verify_webhook_auth(
    config: &ProviderConfig,
    path_secret: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> HubResult<()> {
    let app_secret = config
        .secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let verify_secret = config
        .verify
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if app_secret.is_none() && verify_secret.is_none() {
        return Err(HubError::new(
            403,
            "SIGNATURE",
            "Chưa cấu hình khóa xác thực webhook TikTok.",
        ));
    }

    let mut authenticated = false;
    let path_secret = path_secret.trim();

    if !path_secret.is_empty() {
        let expected_path = verify_secret.or(app_secret).unwrap_or("");
        if expected_path.is_empty() || !constant_time_eq(path_secret, expected_path) {
            return Err(HubError::new(
                403,
                "SIGNATURE",
                "Khóa xác thực đường dẫn webhook TikTok không hợp lệ.",
            ));
        }
        authenticated = true;
    } else if let Some(expected_verify) = verify_secret {
        if let Some(hdr_secret) = find_header(headers, &["x-webhook-secret", "x-tiktok-secret"]) {
            if !constant_time_eq(hdr_secret, expected_verify) {
                return Err(HubError::new(
                    403,
                    "SIGNATURE",
                    "Khóa xác thực webhook TikTok không hợp lệ.",
                ));
            }
            authenticated = true;
        }
    }

    if let Some(sig_header) = find_header(headers, &["tiktok-signature", "x-tiktok-signature"]) {
        let signing_key = app_secret.or(verify_secret).unwrap_or("");
        if !verify_tiktok_signature(body, sig_header, signing_key, hub_proto::now_s()) {
            return Err(HubError::new(
                403,
                "SIGNATURE",
                "Chữ ký TikTok-Signature không hợp lệ hoặc đã quá hạn.",
            ));
        }
        authenticated = true;
    } else if app_secret.is_some() && !authenticated {
        return Err(HubError::new(
            403,
            "SIGNATURE",
            "Thiếu chữ ký TikTok-Signature.",
        ));
    }

    if !authenticated {
        return Err(HubError::new(
            403,
            "SIGNATURE",
            "Yêu cầu webhook TikTok chưa được xác thực.",
        ));
    }
    Ok(())
}

fn parse_content_object(payload: &Value) -> HubResult<Value> {
    let mut obj = match payload.get("content") {
        Some(Value::String(s)) => {
            if s.len() > 64_000 {
                return Err(HubError::invalid("Nội dung sự kiện webhook TikTok quá lớn."));
            }
            let parsed: Value = serde_json::from_str(s).map_err(|_| {
                HubError::invalid("Trường content trong webhook TikTok không phải JSON hợp lệ.")
            })?;
            if !parsed.is_object() {
                return Err(HubError::invalid(
                    "Trường content trong webhook TikTok phải là JSON object.",
                ));
            }
            parsed
        }
        Some(val @ Value::Object(_)) => val.clone(),
        _ => payload.clone(),
    };

    if let Some(map) = obj.as_object_mut() {
        if !map.contains_key("timestamp") && !map.contains_key("create_time") {
            if let Some(ts) = payload.get("create_time").or_else(|| payload.get("timestamp")) {
                map.insert("create_time".to_string(), ts.clone());
            }
        }
        if !map.contains_key("conversation_id") {
            if let Some(cid) = payload.get("conversation_id") {
                map.insert("conversation_id".to_string(), cid.clone());
            }
        }
    }

    Ok(obj)
}

pub async fn handle_webhook(
    store: &HubStore,
    secret: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> HubResult<Value> {
    let config = store
        .list_configs()
        .await?
        .into_iter()
        .find(|cfg| cfg.provider == HubProvider::Tiktok)
        .ok_or_else(|| {
            HubError::new(
                403,
                "CONFIG",
                "Chưa cấu hình ứng dụng TikTok để nhận webhook.",
            )
        })?;

    verify_webhook_auth(&config, secret, headers, body)?;

    let raw_str = std::str::from_utf8(body)
        .map_err(|_| HubError::invalid("Thân webhook TikTok không phải UTF-8 hợp lệ."))?;
    let payload: Value = serde_json::from_str(raw_str)
        .map_err(|_| HubError::invalid("Thân webhook TikTok không phải JSON hợp lệ."))?;

    if !payload.is_object() {
        return Err(HubError::invalid(
            "Thân webhook TikTok phải là đối tượng JSON.",
        ));
    }

    if let Some(challenge) = payload.get("challenge").and_then(Value::as_str) {
        if payload.get("event").is_none() {
            return Ok(json!({ "ok": true, "challenge": challenge }));
        }
    }

    if !config.id.trim().is_empty() {
        if let Some(client_key) = payload
            .get("client_key")
            .or_else(|| payload.get("app_id"))
            .and_then(Value::as_str)
        {
            if client_key != config.id {
                return Err(HubError::new(
                    403,
                    "BINDING",
                    "client_key trong webhook không khớp cấu hình ứng dụng TikTok.",
                ));
            }
        }
    }

    let event_name = payload
        .get("event")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();

    let is_dm_in = event_name == "im_receive_msg";
    let is_dm_out = event_name == "im_send_msg";
    let is_comment = matches!(
        event_name.as_str(),
        "comment" | "comment_create" | "comment.create" | "video.comment"
    );

    if !is_dm_in && !is_dm_out && !is_comment {
        return Ok(json!({
            "ok": true,
            "ignored": true,
            "event": event_name,
        }));
    }

    let business_id = payload
        .get("user_openid")
        .or_else(|| payload.get("business_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| HubError::invalid("Thiếu user_openid/business_id trong webhook TikTok."))?;

    let acc_key = account_key(HubProvider::Tiktok, business_id);
    let Some(account) = store.get_account(&acc_key).await? else {
        return Ok(json!({
            "ok": true,
            "ignored": true,
            "reason": "unknown_account",
        }));
    };

    let content = parse_content_object(&payload)?;
    let normalized = if is_comment {
        normalize_comment_event(&content, &account.id)?
    } else {
        let expected_dir = if is_dm_out {
            Direction::Out
        } else {
            Direction::In
        };
        normalize_message(&content, &account.id, Some(expected_dir))?
    };

    if normalized.message.at > hub_proto::now_ms() + FUTURE_SKEW_MS {
        return Err(HubError::invalid(
            "Timestamp sự kiện webhook TikTok vượt quá thời gian hiện tại.",
        ));
    }

    let existing_thread = store
        .get_thread(&account.account_key, &normalized.thread_id)
        .await?;
    let incoming_thread = PemaHubThread {
        id: normalized.thread_id.clone(),
        name: normalized.peer_name.clone().unwrap_or_default(),
        peer: normalized.peer_id.clone(),
        at: normalized.message.at,
        snippet: normalized
            .message
            .text
            .as_deref()
            .map(snippet_of)
            .filter(|s| !s.is_empty()),
        unread: normalized.message.direction == Direction::In,
        comment: normalized.is_comment,
        livestream: false,
        post: normalized.post_id.clone(),
        tags: Vec::new(),
        remote: None,
    };
    let merged_thread = merge_thread(existing_thread, incoming_thread);
    store
        .upsert_thread(&account.account_key, &merged_thread)
        .await?;

    store
        .upsert_message(
            &account.account_key,
            &normalized.thread_id,
            &normalized.message,
            normalized.message.sender.as_deref(),
            normalized.message.sender_name.as_deref(),
            normalized.message.parent.as_deref(),
        )
        .await?;

    let mut metadata = BTreeMap::new();
    metadata.insert("platform".to_string(), "tiktok".to_string());
    metadata.insert("account_key".to_string(), account.account_key.clone());
    metadata.insert("event".to_string(), event_name.clone());
    if let Some(peer_name) = normalized.peer_name.as_deref().filter(|s| !s.is_empty()) {
        metadata.insert("sender_name".to_string(), peer_name.to_string());
    }
    if normalized.is_comment {
        metadata.insert("thread_type".to_string(), "comment".to_string());
        if let Some(cid) = normalized.message.comment_id.as_deref() {
            metadata.insert("comment_id".to_string(), cid.to_string());
        }
        if let Some(post_id) = normalized.post_id.as_deref() {
            metadata.insert("video_id".to_string(), post_id.to_string());
        }
    }

    let hook_text = normalized.message.text.clone().unwrap_or_default();
    let user_id = normalized
        .peer_id
        .clone()
        .unwrap_or_else(|| normalized.thread_id.clone());

    let hook_event = match normalized.message.direction {
        Direction::In => HookEvent::Inbound(InboundEvent {
            conversation_id: normalized.thread_id.clone(),
            user_id,
            message_id: normalized.message.id.clone(),
            text: hook_text,
            metadata,
        }),
        Direction::Out => HookEvent::Observed(ObservedEvent {
            conversation_id: normalized.thread_id.clone(),
            sender_id: account.id.clone(),
            message_id: normalized.message.id.clone(),
            text: hook_text,
            origin: ObservedOrigin::Own,
            is_group: false,
            sender_name: account.name.clone(),
            user_id,
            answered: false,
            at: timestamp_to_iso8601(normalized.message.at),
            metadata,
        }),
    };

    let enqueued = store
        .enqueue_hook(
            ConnectorKind::Tiktok,
            &account.channel_name,
            &normalized.message.id,
            &hook_event,
        )
        .await?;

    Ok(json!({
        "ok": true,
        "event": event_name,
        "accountKey": account.account_key,
        "threadId": normalized.thread_id,
        "messageId": normalized.message.id,
        "enqueued": enqueued,
    }))
}
