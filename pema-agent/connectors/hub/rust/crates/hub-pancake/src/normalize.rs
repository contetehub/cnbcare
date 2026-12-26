use std::collections::HashSet;
use std::sync::LazyLock;

use chrono::{DateTime, NaiveDateTime, Utc};
use hub_proto::{
    now_ms, Direction, HubError, HubProvider, HubResult, PemaHubMessage, PemaHubTag, PemaHubThread,
    MAX_ID_CHARS,
};
use hub_store::StoredAccount;
use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};

const MAX_IMAGES: usize = 30;
const MAX_URL_LEN: usize = 8192;

static BR_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<br\s*/?>").expect("static regex is valid"));
static HTML_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<[^>]{1,2048}>").expect("static regex is valid"));

pub(crate) fn truncate_chars(s: &str, max_chars: usize) -> String {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => s[..idx].to_string(),
        None => s.to_string(),
    }
}

pub(crate) fn clean_str(v: Option<&Value>) -> String {
    v.and_then(Value::as_str).unwrap_or_default().to_string()
}

pub(crate) fn plain_text(v: Option<&Value>) -> String {
    let raw = clean_str(v);
    if raw.is_empty() {
        return String::new();
    }
    let with_newlines = BR_TAG.replace_all(&raw, "\n");
    let without_tags = HTML_TAG.replace_all(&with_newlines, "");
    without_tags
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .trim()
        .to_string()
}

/// Pancake may return integer or string IDs; preserve full precision without float rounding.
pub(crate) fn pancake_id(v: Option<&Value>) -> Option<String> {
    let raw = match v? {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                if u == 0 {
                    return None;
                }
                u.to_string()
            } else if let Some(i) = n.as_i64() {
                if i <= 0 {
                    return None;
                }
                i.to_string()
            } else {
                return None;
            }
        }
        _ => return None,
    };
    if raw.is_empty() || raw.contains('\0') || raw.chars().count() > MAX_ID_CHARS {
        return None;
    }
    Some(raw)
}

pub(crate) fn parse_timestamp_ms(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => {
            let raw = n
                .as_i64()
                .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok()))
                .unwrap_or(0);
            if raw <= 0 {
                now_ms()
            } else if raw >= 10_000_000_000 {
                raw
            } else {
                raw.saturating_mul(1000)
            }
        }
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return now_ms();
            }
            if let Ok(n) = trimmed.parse::<i64>() {
                return if n >= 10_000_000_000 {
                    n
                } else {
                    n.saturating_mul(1000)
                };
            }
            if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
                return dt.timestamp_millis();
            }
            // Pancake omits the timezone suffix on UTC ISO timestamps.
            let with_z = format!("{trimmed}Z");
            if let Ok(dt) = DateTime::parse_from_rfc3339(&with_z) {
                return dt.timestamp_millis();
            }
            for fmt in [
                "%Y-%m-%dT%H:%M:%S%.f",
                "%Y-%m-%dT%H:%M:%S",
                "%Y-%m-%d %H:%M:%S%.f",
                "%Y-%m-%d %H:%M:%S",
            ] {
                if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, fmt) {
                    return naive.and_utc().timestamp_millis();
                }
            }
            now_ms()
        }
        _ => now_ms(),
    }
}

pub(crate) fn format_iso_utc(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or_else(Utc::now)
        .to_rfc3339()
}

pub(crate) fn parse_tags(v: Option<&Value>) -> Vec<PemaHubTag> {
    let Some(arr) = v.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if obj.get("is_deactive").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let name = truncate_chars(
            obj.get("text")
                .or_else(|| obj.get("name"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim(),
            200,
        );
        if name.is_empty() {
            continue;
        }
        out.push(PemaHubTag {
            id: pancake_id(obj.get("id")),
            name,
        });
    }
    out
}

pub(crate) fn extract_photos(v: Option<&Value>) -> Vec<String> {
    let Some(arr) = v.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let kind = obj
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let mime_type = obj
            .get("mime_type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let is_image = matches!(kind.as_str(), "photo" | "image" | "sticker")
            || mime_type.starts_with("image/");
        if !is_image {
            continue;
        }
        let url = obj
            .get("url")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                obj.get("payload")
                    .and_then(|p| p.get("url"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                obj.get("thumbnail")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            });
        if let Some(u) = url {
            if u.len() <= MAX_URL_LEN && seen.insert(u.to_string()) {
                out.push(u.to_string());
                if out.len() >= MAX_IMAGES {
                    break;
                }
            }
        }
    }
    out
}

pub(crate) fn normalize_pancake_thread(page_id: &str, c: &Value) -> Option<PemaHubThread> {
    let obj = c.as_object()?;
    if let Some(row_page_id) = pancake_id(obj.get("page_id")) {
        if row_page_id != page_id {
            return None;
        }
    }
    let kind = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("INBOX")
        .to_ascii_uppercase();
    let livestream = matches!(kind.as_str(), "LIVESTREAM" | "COMMENT_LIVESTREAM");
    if kind != "INBOX" && kind != "COMMENT" && !livestream {
        return None;
    }
    let remote = pancake_id(obj.get("id"))?;
    let comment = kind == "COMMENT" || livestream;
    let id = if livestream {
        format!("live:{remote}")
    } else if comment {
        format!("comment:{remote}")
    } else {
        remote.clone()
    };

    let from = obj.get("from").and_then(Value::as_object);
    let from_id = from.and_then(|f| pancake_id(f.get("id")));
    let from_name = from
        .and_then(|f| f.get("name"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            obj.get("customers")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|first| first.get("name"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_default();

    let peer = if comment {
        remote.clone()
    } else {
        match from_id {
            Some(ref fid) if fid != page_id => fid.clone(),
            _ => remote.clone(),
        }
    };

    let snippet_raw = plain_text(obj.get("snippet"));
    let snippet = if snippet_raw.is_empty() {
        None
    } else {
        Some(truncate_chars(&snippet_raw, 140))
    };

    Some(PemaHubThread {
        id,
        name: truncate_chars(from_name.trim(), 200),
        peer: Some(peer),
        at: parse_timestamp_ms(obj.get("updated_at")),
        snippet,
        unread: obj.get("seen").and_then(Value::as_bool) == Some(false),
        comment,
        livestream,
        post: pancake_id(obj.get("post_id")),
        tags: parse_tags(obj.get("tags")),
        remote: Some(remote),
    })
}

pub(crate) fn normalize_pancake_message(
    account: &StoredAccount,
    thread: &PemaHubThread,
    v: &Value,
) -> HubResult<PemaHubMessage> {
    let obj = v
        .as_object()
        .ok_or_else(|| HubError::invalid("Dữ liệu tin nhắn Pancake không hợp lệ."))?;
    let expected_remote = thread.remote.as_deref().unwrap_or(&thread.id);

    if let Some(pid) = pancake_id(obj.get("page_id")) {
        if pid != account.id {
            return Err(HubError::new(
                400,
                "BINDING",
                "Tin nhắn không thuộc trang đã chọn.",
            ));
        }
    }
    if let Some(cid) = pancake_id(obj.get("conversation_id")) {
        if cid != expected_remote && cid != thread.id {
            return Err(HubError::new(
                400,
                "BINDING",
                "Tin nhắn không thuộc hội thoại đã chọn.",
            ));
        }
    }
    if let Some(kind) = obj.get("type").and_then(Value::as_str) {
        let kind_upper = kind.to_ascii_uppercase();
        let valid_kind = if thread.livestream {
            matches!(
                kind_upper.as_str(),
                "COMMENT" | "LIVESTREAM" | "COMMENT_LIVESTREAM"
            )
        } else if thread.comment {
            kind_upper == "COMMENT"
        } else {
            kind_upper == "INBOX"
        };
        if !valid_kind {
            return Err(HubError::new(
                400,
                "BINDING",
                "Loại tin nhắn không khớp với hội thoại đã chọn.",
            ));
        }
    }

    let id = pancake_id(obj.get("id"))
        .ok_or_else(|| HubError::invalid("Tin nhắn Pancake thiếu mã định danh."))?;
    let from = obj.get("from").and_then(Value::as_object);
    let from_id = from.and_then(|f| pancake_id(f.get("id")));
    let from_name = from
        .and_then(|f| f.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let is_out = from_id.as_deref() == Some(account.id.as_str());

    let removed = obj.get("is_removed").and_then(Value::as_bool) == Some(true);
    let body = if removed {
        "[Đã xóa]".to_string()
    } else {
        let original = clean_str(obj.get("original_message")).trim().to_string();
        if !original.is_empty() {
            original
        } else {
            plain_text(obj.get("message"))
        }
    };
    let images = if removed {
        Vec::new()
    } else {
        extract_photos(obj.get("attachments"))
    };
    let text = if body.is_empty() && !images.is_empty() {
        None
    } else {
        Some(body)
    };
    let at = parse_timestamp_ms(obj.get("inserted_at").or_else(|| obj.get("created_at")));

    if thread.comment {
        let linked = match obj.get("private_reply_conversation") {
            Some(Value::String(s)) => !s.trim().is_empty(),
            Some(Value::Object(map)) => pancake_id(map.get("id")).is_some(),
            _ => false,
        };
        let sender_name = if !from_name.is_empty() {
            truncate_chars(from_name, 200)
        } else if is_out {
            account.name.clone()
        } else {
            "Người bình luận".to_string()
        };
        let can_private = !thread.livestream
            && !removed
            && !is_out
            && from_id.is_some()
            && thread.post.is_some()
            && !linked
            && obj.get("can_reply_privately").and_then(Value::as_bool) == Some(true);
        let can_reply = !thread.livestream
            && !is_out
            && !removed
            && obj.get("can_comment").and_then(Value::as_bool).unwrap_or(true);

        Ok(PemaHubMessage {
            id: id.clone(),
            client_id: None,
            direction: if is_out {
                Direction::Out
            } else {
                Direction::In
            },
            at,
            text,
            images,
            can_reply,
            can_private,
            private_sent: linked,
            removed,
            comment_id: Some(id),
            sender: from_id,
            sender_name: Some(sender_name),
            parent: pancake_id(obj.get("parent_id")),
        })
    } else {
        Ok(PemaHubMessage {
            id,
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
            removed,
            comment_id: None,
            sender: from_id,
            sender_name: if from_name.is_empty() {
                None
            } else {
                Some(truncate_chars(from_name, 200))
            },
            parent: pancake_id(obj.get("parent_id"))
                .or_else(|| pancake_id(obj.get("reply_message_id"))),
        })
    }
}

pub(crate) fn sha256_hex(input: &str) -> String {
    hex::encode(Sha256::digest(input.as_bytes()))
}

/// Signed CDN URLs remain in the store; browsers receive either opaque `blob:` refs or URL hashes.
pub(crate) fn for_browser_message(mut msg: PemaHubMessage) -> PemaHubMessage {
    if !msg.images.is_empty() {
        msg.images = msg
            .images
            .into_iter()
            .map(|item| {
                if item.starts_with("blob:") {
                    item
                } else {
                    sha256_hex(&item)
                }
            })
            .collect();
    }
    msg
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubChannel {
    Facebook,
    Zalo,
    Tiktok,
    Pancake,
}

pub(crate) fn sub_channel(account: &StoredAccount) -> SubChannel {
    match account.provider {
        HubProvider::Facebook => SubChannel::Facebook,
        HubProvider::Zalo => SubChannel::Zalo,
        HubProvider::Tiktok => SubChannel::Tiktok,
        HubProvider::Pancake => {
            if !account.id.is_empty() && account.id.bytes().all(|b| b.is_ascii_digit()) {
                SubChannel::Facebook
            } else if account.id.starts_with("zl_") {
                SubChannel::Zalo
            } else if account.id.starts_with("ttm_") {
                SubChannel::Tiktok
            } else {
                SubChannel::Pancake
            }
        }
    }
}

pub(crate) fn reply_window_hours(account: &StoredAccount) -> i64 {
    match sub_channel(account) {
        SubChannel::Zalo => 168,
        SubChannel::Tiktok => 48,
        SubChannel::Facebook | SubChannel::Pancake => 24,
    }
}

pub(crate) fn max_text_chars(account: &StoredAccount) -> usize {
    match sub_channel(account) {
        SubChannel::Tiktok => 6000,
        _ => 2000,
    }
}
