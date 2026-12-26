use chrono::{DateTime, SecondsFormat, Utc};
use hub_proto::{
    leaks_prompt, Direction, HubError, HubResult, PemaHubMessage, PemaHubThread, MAX_ID_CHARS,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::window::{TIKTOK_MAX_IMAGE_BYTES, TIKTOK_MAX_TEXT_CHARS};

const MAX_NAME_CHARS: usize = 200;
const MAX_SNIPPET_CHARS: usize = 140;
const SECONDS_THRESHOLD: i64 = 10_000_000_000;

#[derive(Debug, Clone)]
pub struct NormalizedMessage {
    pub message: PemaHubMessage,
    pub thread_id: String,
    pub peer_id: Option<String>,
    pub peer_name: Option<String>,
    pub post_id: Option<String>,
    pub is_comment: bool,
}

pub fn validate_id<'a>(value: &'a str, field: &str) -> HubResult<&'a str> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.contains('\0') || trimmed.chars().count() > MAX_ID_CHARS {
        return Err(HubError::invalid(format!("Trường {field} không hợp lệ.")));
    }
    Ok(trimmed)
}

pub fn validate_text(text: &str) -> HubResult<&str> {
    if leaks_prompt(text) {
        return Err(HubError::refused(
            "Câu trả lời có dấu hiệu lộ hướng dẫn nội bộ nên không được gửi.",
        ));
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(HubError::invalid("Nội dung tin nhắn không được để trống."));
    }
    if text.chars().count() > TIKTOK_MAX_TEXT_CHARS {
        return Err(HubError::invalid(format!(
            "Tin nhắn văn bản TikTok tối đa {TIKTOK_MAX_TEXT_CHARS} ký tự."
        )));
    }
    Ok(text)
}

pub fn detect_any_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some("image/jpeg");
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF89a" || &bytes[..6] == b"GIF87a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

pub fn detect_allowed_image_mime(
    declared_mime: &str,
    bytes: &[u8],
) -> HubResult<(&'static str, &'static str)> {
    if bytes.is_empty() {
        return Err(HubError::invalid("Tệp ảnh không có dữ liệu."));
    }
    if bytes.len() > TIKTOK_MAX_IMAGE_BYTES {
        return Err(HubError::new(
            413,
            "TOO_LARGE",
            "Ảnh gửi qua TikTok không được vượt quá 3MB.",
        ));
    }
    let detected = match detect_any_image_mime(bytes) {
        Some("image/jpeg") => ("image/jpeg", "jpg"),
        Some("image/png") => ("image/png", "png"),
        _ => {
            return Err(HubError::invalid(
                "TikTok chỉ hỗ trợ ảnh định dạng JPEG hoặc PNG hợp lệ.",
            ));
        }
    };
    let declared = declared_mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !declared.is_empty()
        && declared != "application/octet-stream"
        && declared != "image/jpeg"
        && declared != "image/jpg"
        && declared != "image/png"
    {
        return Err(HubError::invalid(
            "TikTok chỉ hỗ trợ MIME image/jpeg hoặc image/png.",
        ));
    }
    Ok(detected)
}

pub fn sanitize_image_filename(raw: Option<&str>, ext: &str) -> String {
    let stem = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            let clean: String = s
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
                        c
                    } else {
                        '_'
                    }
                })
                .take(80)
                .collect();
            clean.trim_matches('.').to_string()
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "image".to_string());

    let lower = stem.to_ascii_lowercase();
    if lower.ends_with(".png") || lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        stem
    } else {
        format!("{stem}.{ext}")
    }
}

pub fn photo_ref_hash(raw: &str) -> String {
    hex::encode(Sha256::digest(raw.as_bytes()))
}

pub fn for_browser(msg: &PemaHubMessage) -> PemaHubMessage {
    let mut out = msg.clone();
    if !out.images.is_empty() {
        out.images = out.images.iter().map(|url| photo_ref_hash(url)).collect();
    }
    out
}

pub fn normalize_timestamp_ms(value: &Value) -> Option<i64> {
    let raw = match value {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }?;
    if raw <= 0 {
        return None;
    }
    if raw < SECONDS_THRESHOLD {
        raw.checked_mul(1_000)
    } else {
        Some(raw)
    }
}

pub fn timestamp_to_iso8601(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn snippet_of(text: &str) -> String {
    text.trim().chars().take(MAX_SNIPPET_CHARS).collect()
}

fn opt_trimmed(v: Option<&Value>, max_chars: usize) -> Option<String> {
    let s = v?.as_str()?.trim();
    if s.is_empty() || s.contains('\0') {
        return None;
    }
    Some(s.chars().take(max_chars).collect())
}

fn opt_id_field(obj: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(val) = obj.get(*key) {
            if let Some(s) = val.as_str() {
                let t = s.trim();
                if !t.is_empty() && !t.contains('\0') && t.chars().count() <= MAX_ID_CHARS {
                    return Some(t.to_string());
                }
            }
        }
    }
    None
}

fn extract_user_name(obj: &Value) -> Option<String> {
    for key in ["display_name", "nickname", "name", "username", "unique_id"] {
        if let Some(name) = opt_trimmed(obj.get(key), MAX_NAME_CHARS) {
            return Some(name);
        }
    }
    None
}

fn preview_non_text(kind: &str) -> String {
    let label = match kind {
        "IMAGE" => "Ảnh",
        "SHARE_POST" => "Bài đăng",
        "VOICE" => "Tin thoại",
        "STICKER" => "Nhãn dán",
        _ => "Định dạng khác",
    };
    if kind == "IMAGE" {
        "[Ảnh]".to_string()
    } else {
        format!("[{label} · chưa hỗ trợ xem]")
    }
}

pub fn normalize_conversation(raw: &Value) -> Option<PemaHubThread> {
    let id = opt_id_field(raw, &["conversation_id", "id"])?;
    let at = raw
        .get("update_time")
        .or_else(|| raw.get("updated_at"))
        .or_else(|| raw.get("last_message_time"))
        .and_then(normalize_timestamp_ms)
        .unwrap_or_else(hub_proto::now_ms);

    let peer_obj = raw
        .get("participant")
        .or_else(|| raw.get("other_user"))
        .or_else(|| raw.get("peer"))
        .or_else(|| raw.get("user"));

    let peer = peer_obj
        .and_then(|u| opt_id_field(u, &["id", "open_id", "user_id", "unique_identifier"]))
        .or_else(|| opt_id_field(raw, &["peer_id", "user_id", "open_id", "unique_identifier"]));

    let name = peer_obj
        .and_then(extract_user_name)
        .or_else(|| extract_user_name(raw))
        .unwrap_or_default();

    let snippet = raw
        .get("last_message")
        .and_then(|m| m.get("text").and_then(|t| t.get("body")).or_else(|| m.get("text")))
        .and_then(Value::as_str)
        .or_else(|| raw.get("snippet").and_then(Value::as_str))
        .map(snippet_of)
        .filter(|s| !s.is_empty());

    let unread = raw
        .get("unread_count")
        .and_then(Value::as_i64)
        .is_some_and(|n| n > 0)
        || raw
            .get("unread")
            .and_then(Value::as_bool)
            .unwrap_or(false);

    Some(PemaHubThread {
        id,
        name,
        peer,
        at,
        snippet,
        unread,
        comment: false,
        livestream: false,
        post: None,
        tags: Vec::new(),
        remote: None,
    })
}

pub fn merge_thread(existing: Option<PemaHubThread>, incoming: PemaHubThread) -> PemaHubThread {
    let Some(old) = existing else {
        return incoming;
    };
    PemaHubThread {
        id: incoming.id,
        name: if incoming.name.trim().is_empty() {
            old.name
        } else {
            incoming.name
        },
        peer: incoming.peer.or(old.peer),
        at: incoming.at.max(old.at),
        snippet: incoming.snippet.or(old.snippet),
        unread: incoming.unread || old.unread,
        comment: incoming.comment || old.comment,
        livestream: incoming.livestream || old.livestream,
        post: incoming.post.or(old.post),
        tags: if incoming.tags.is_empty() {
            old.tags
        } else {
            incoming.tags
        },
        remote: incoming.remote.or(old.remote),
    }
}

pub fn normalize_message(
    raw: &Value,
    business_id: &str,
    expected_direction: Option<Direction>,
) -> HubResult<NormalizedMessage> {
    let message_id = opt_id_field(raw, &["message_id", "id"])
        .ok_or_else(|| HubError::invalid("Thiếu message_id trong dữ liệu TikTok."))?;
    let thread_id = opt_id_field(raw, &["conversation_id", "thread_id"])
        .ok_or_else(|| HubError::invalid("Thiếu conversation_id trong dữ liệu TikTok."))?;

    let from_obj = raw.get("from_user").unwrap_or(&Value::Null);
    let to_obj = raw.get("to_user").unwrap_or(&Value::Null);
    let from_id = opt_id_field(from_obj, &["id", "open_id", "user_id"])
        .or_else(|| opt_id_field(raw, &["from_id", "sender_id"]));
    let to_id = opt_id_field(to_obj, &["id", "open_id", "user_id"])
        .or_else(|| opt_id_field(raw, &["to_id", "recipient_id"]));
    let from_role = from_obj
        .get("role")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_uppercase());
    let to_role = to_obj
        .get("role")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_uppercase());

    let is_inbound = (from_role.as_deref() == Some("PERSONAL_ACCOUNT")
        && to_role.as_deref() == Some("BUSINESS_ACCOUNT")
        && to_id.as_deref() == Some(business_id))
        || (from_role.is_none()
            && to_role.is_none()
            && to_id.as_deref() == Some(business_id)
            && from_id.as_deref() != Some(business_id));

    let is_outbound = (from_role.as_deref() == Some("BUSINESS_ACCOUNT")
        && from_id.as_deref() == Some(business_id)
        && to_role.as_deref() == Some("PERSONAL_ACCOUNT"))
        || (from_role.is_none()
            && to_role.is_none()
            && from_id.as_deref() == Some(business_id));

    let direction = if is_inbound {
        Direction::In
    } else if is_outbound {
        Direction::Out
    } else {
        return Err(HubError::new(
            403,
            "WRONG_ACCOUNT",
            "Tài khoản TikTok Business trong tin nhắn không khớp binding.",
        ));
    };

    if let Some(expected) = expected_direction {
        if direction != expected {
            return Err(HubError::new(
                403,
                "BINDING",
                "Chiều tin nhắn TikTok không khớp với loại sự kiện.",
            ));
        }
    }

    let peer_id = match direction {
        Direction::In => from_id
            .clone()
            .or_else(|| opt_id_field(raw, &["unique_identifier"])),
        Direction::Out => to_id
            .clone()
            .or_else(|| opt_id_field(raw, &["unique_identifier"])),
    };

    if let Some(uid) = opt_id_field(raw, &["unique_identifier"]) {
        if let Some(peer) = peer_id.as_deref() {
            if uid != peer {
                return Err(HubError::new(
                    403,
                    "BINDING",
                    "Định danh khách hàng TikTok không khớp.",
                ));
            }
        }
    }

    let at = raw
        .get("timestamp")
        .or_else(|| raw.get("create_time"))
        .and_then(normalize_timestamp_ms)
        .ok_or_else(|| HubError::invalid("Timestamp tin nhắn TikTok không hợp lệ."))?;

    let kind = raw
        .get("message_type")
        .or_else(|| raw.get("type"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "TEXT".to_string());

    let mut images = Vec::new();
    let text = if kind == "TEXT" {
        raw.get("text")
            .and_then(|t| t.get("body").or(Some(t)))
            .and_then(Value::as_str)
            .map(|s| s.chars().take(12_000).collect::<String>())
    } else {
        if kind == "IMAGE" {
            if let Some(img_obj) = raw.get("image").or_else(|| raw.get("media")) {
                if let Some(url) = img_obj
                    .get("url")
                    .or_else(|| img_obj.get("image_url"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|u| u.starts_with("https://") && u.len() <= 8192)
                {
                    images.push(url.to_string());
                }
            }
        }
        Some(preview_non_text(&kind))
    };

    let sender_name = opt_trimmed(raw.get("sender"), MAX_NAME_CHARS)
        .or_else(|| extract_user_name(from_obj));
    let peer_name = match direction {
        Direction::In => sender_name.clone(),
        Direction::Out => extract_user_name(to_obj),
    };

    let comment_id = raw
        .get("referenced_comment_info")
        .and_then(|c| opt_id_field(c, &["comment_id"]))
        .or_else(|| opt_id_field(raw, &["comment_id"]));

    let parent = raw
        .get("referenced_message_info")
        .and_then(|r| opt_id_field(r, &["referenced_message_id", "message_id"]))
        .or_else(|| opt_id_field(raw, &["reply_to_message_id", "parent_message_id"]))
        .or_else(|| comment_id.clone());

    let message = PemaHubMessage {
        id: message_id,
        client_id: None,
        direction,
        at,
        text,
        images,
        can_reply: false,
        can_private: false,
        private_sent: false,
        removed: false,
        comment_id,
        sender: from_id,
        sender_name,
        parent,
    };

    Ok(NormalizedMessage {
        message,
        thread_id,
        peer_id,
        peer_name,
        post_id: None,
        is_comment: false,
    })
}

pub fn normalize_comment_event(raw: &Value, business_id: &str) -> HubResult<NormalizedMessage> {
    let comment_id = opt_id_field(raw, &["comment_id", "id"])
        .ok_or_else(|| HubError::invalid("Thiếu comment_id trong sự kiện bình luận TikTok."))?;
    let post_id = opt_id_field(raw, &["video_id", "item_id", "post_id"]);
    let thread_id = opt_id_field(raw, &["conversation_id", "thread_id"]).unwrap_or_else(|| {
        match post_id.as_deref() {
            Some(vid) => format!("comment:{vid}"),
            None => format!("comment:{comment_id}"),
        }
    });

    let from_obj = raw
        .get("from_user")
        .or_else(|| raw.get("user"))
        .or_else(|| raw.get("commenter"))
        .unwrap_or(&Value::Null);
    let sender = opt_id_field(from_obj, &["id", "open_id", "user_id", "unique_identifier"])
        .or_else(|| opt_id_field(raw, &["user_id", "from_user_id", "commenter_id", "unique_identifier"]));
    let sender_name = extract_user_name(from_obj)
        .or_else(|| opt_trimmed(raw.get("username"), MAX_NAME_CHARS))
        .or_else(|| opt_trimmed(raw.get("display_name"), MAX_NAME_CHARS))
        .or_else(|| opt_trimmed(raw.get("sender_name"), MAX_NAME_CHARS));

    let direction = if sender.as_deref() == Some(business_id) {
        Direction::Out
    } else {
        Direction::In
    };

    let at = raw
        .get("create_time")
        .or_else(|| raw.get("timestamp"))
        .and_then(normalize_timestamp_ms)
        .unwrap_or_else(hub_proto::now_ms);

    let text = raw
        .get("text")
        .and_then(|t| t.get("body").or(Some(t)))
        .or_else(|| raw.get("comment_text"))
        .or_else(|| raw.get("content"))
        .and_then(Value::as_str)
        .map(|s| s.chars().take(12_000).collect::<String>());

    let parent = opt_id_field(raw, &["parent_comment_id", "reply_to_comment_id"]);
    let can_engage = direction == Direction::In;

    let message = PemaHubMessage {
        id: comment_id.clone(),
        client_id: None,
        direction,
        at,
        text,
        images: Vec::new(),
        can_reply: can_engage,
        can_private: can_engage,
        private_sent: false,
        removed: false,
        comment_id: Some(comment_id),
        sender: sender.clone(),
        sender_name: sender_name.clone(),
        parent,
    };

    Ok(NormalizedMessage {
        message,
        thread_id,
        peer_id: sender,
        peer_name: sender_name,
        post_id,
        is_comment: true,
    })
}
