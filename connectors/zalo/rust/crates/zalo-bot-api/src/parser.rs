//! Parser turning a Zalo Bot API update into a normalized inbound message.
//!
//! Ported from `connectors/zalo/src/zalo_connector/bot/parser.py`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::types::{ZaloBotMessage, ZaloBotUpdate};

pub const MAX_TEXT: usize = 20000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedBotInbound {
    pub account_id: String,
    pub thread_id: String,
    pub is_group: bool,
    pub sender_id: String,
    pub sender_name: String,
    pub message_id: String,
    pub text: String,
    pub image_urls: Vec<String>,
    pub mentions_me: bool,
}

/// Label for a message kind that carries no text so an agent turn is not triggered on a blank
/// payload or silently dropped on a channel with no `offset`.
pub fn nhan_loai_tin_khong_co_chu(event_name: &str, m: &ZaloBotMessage) -> &'static str {
    if event_name == "message.sticker.received" || is_non_empty(&m.sticker) {
        return "[gửi một sticker]";
    }
    if event_name == "message.voice.received" || is_non_empty(&m.voice_url) {
        return "[gửi một tin thoại]";
    }
    // An image whose URL was extracted stays empty because it is already in `image_urls`.
    if is_non_empty(&m.photo) || is_non_empty(&m.photo_url) {
        return "";
    }
    // An image whose URL could not be extracted must keep a label so the message is not dropped.
    if event_name == "message.image.received" {
        return "[gửi một ảnh bot chưa đọc được]";
    }
    "[gửi một nội dung bot chưa đọc được]"
}

/// Converts one `ZaloBotUpdate` into `ParsedBotInbound`.
///
/// Returns `None` for updates without a message, without a chat/sender ID, or sent by a bot.
pub fn parse_bot_update(account_id: &str, update: &ZaloBotUpdate) -> Option<ParsedBotInbound> {
    let m = update.message.as_ref()?;
    if m.from_.as_ref().and_then(|f| f.is_bot) == Some(true) {
        return None;
    }

    let chat_id = m
        .chat
        .as_ref()
        .and_then(|c| c.id.as_deref())
        .filter(|s| !s.is_empty())?;
    let sender_id = m
        .from_
        .as_ref()
        .and_then(|f| f.id.as_deref())
        .filter(|s| !s.is_empty())?;

    let raw_text = m
        .text
        .as_deref()
        .or(m.caption.as_deref())
        .unwrap_or_else(|| nhan_loai_tin_khong_co_chu(&update.event_name, m));
    let text = truncate_chars(raw_text, MAX_TEXT).to_string();

    let image = m
        .photo
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| m.photo_url.as_deref().filter(|s| !s.is_empty()));
    let image_urls = image.map(|url| vec![url.to_string()]).unwrap_or_default();

    let is_group = m
        .chat
        .as_ref()
        .and_then(|c| c.chat_type.as_deref())
        == Some("GROUP");
    let sender_name = m
        .from_
        .as_ref()
        .and_then(|f| f.display_name.as_deref())
        .unwrap_or("")
        .to_string();

    Some(ParsedBotInbound {
        account_id: account_id.to_string(),
        thread_id: chat_id.to_string(),
        is_group,
        sender_id: sender_id.to_string(),
        sender_name,
        message_id: fallback_message_id(m, update),
        text,
        image_urls,
        // In a GROUP, Zalo only pushes an event when the bot is @mentioned or someone replies to
        // a bot message, so any group message reaching here is aimed at the bot.
        mentions_me: true,
    })
}

fn is_non_empty(opt: &Option<String>) -> bool {
    opt.as_deref().is_some_and(|s| !s.is_empty())
}

fn fallback_message_id(m: &ZaloBotMessage, update: &ZaloBotUpdate) -> String {
    if let Some(id) = m.message_id.as_deref().filter(|s| !s.is_empty()) {
        return id.to_string();
    }
    let value = serde_json::to_value(update).unwrap_or(Value::Null);
    let canonical = canonical_json(&value);
    let mut hasher = Sha256::new();
    hasher.update(canonical.as_bytes());
    let digest = hex::encode(hasher.finalize());
    format!("h:{}", &digest[..32])
}

fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical_json(value, &mut out);
    out
}

fn write_canonical_json(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            out.push('{');
            let sorted: BTreeMap<&str, &Value> =
                map.iter().map(|(k, v)| (k.as_str(), v)).collect();
            for (idx, (k, v)) in sorted.into_iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap_or_else(|_| "\"\"".to_string()));
                out.push(':');
                write_canonical_json(v, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_canonical_json(item, out);
            }
            out.push(']');
        }
        other => {
            out.push_str(&serde_json::to_string(other).unwrap_or_else(|_| "null".to_string()));
        }
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}
