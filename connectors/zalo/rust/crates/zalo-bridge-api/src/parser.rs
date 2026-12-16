//! Parse a personal `zca-js` inbound message JSON object into `ParsedPersonalInbound`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::image_variant::pick_image_variant;

pub const TEXT_LIMIT: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedPersonalInbound {
    pub account_id: String,
    pub thread_id: String,
    pub is_group: bool,
    pub sender_id: String,
    pub sender_name: String,
    pub message_id: String,
    pub text: String,
    pub image_urls: Vec<String>,
    pub mentions_me: bool,
    pub is_self: bool,
    pub raw: Map<String, Value>,
}

/// JS `String(value ?? default)` semantics matching `personal/parser.py::_js_string`.
fn js_string(value: Option<&Value>, default: &str) -> String {
    match value {
        None | Some(Value::Null) => default.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && f.fract() == 0.0 {
                    let normalized = if f == 0.0 { 0.0 } else { f };
                    format!("{normalized:.0}")
                } else {
                    n.to_string()
                }
            } else {
                n.to_string()
            }
        }
        Some(other) => other.to_string(),
    }
}

fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n
            .as_f64()
            .map(|f| f != 0.0 && !f.is_nan())
            .unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(arr)) => !arr.is_empty(),
        Some(Value::Object(obj)) => !obj.is_empty(),
    }
}

fn truncate_chars(text: String, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((byte_idx, _)) => text[..byte_idx].to_string(),
        None => text,
    }
}

/// Parse one bridge personal message payload without panicking or failing on malformed inputs.
pub fn parse_personal_message(
    account_id: &str,
    own_id: &str,
    message: &Map<String, Value>,
    image_quality: &str,
) -> ParsedPersonalInbound {
    let empty_map = Map::new();
    let data = message
        .get("data")
        .and_then(Value::as_object)
        .unwrap_or(&empty_map);
    let content = data.get("content");
    let msg_type = js_string(data.get("msgType"), "");

    let mut text = String::new();
    let mut image_urls = Vec::new();
    match content {
        Some(Value::String(s)) => {
            text = s.clone();
        }
        Some(Value::Object(content_map)) => {
            let title_or_desc = match content_map.get("title") {
                Some(v) if !v.is_null() => Some(v),
                _ => content_map.get("description"),
            };
            text = js_string(title_or_desc, "");
            if msg_type.contains("photo") {
                if let Some(picked) = pick_image_variant(content_map, image_quality) {
                    image_urls.push(picked.url);
                }
            }
        }
        _ => {}
    }

    let mentions_me = !own_id.is_empty()
        && data
            .get("mentions")
            .and_then(Value::as_array)
            .map(|mentions| {
                mentions.iter().any(|entry| {
                    let uid = entry.as_object().and_then(|obj| obj.get("uid"));
                    js_string(uid, "undefined") == own_id
                })
            })
            .unwrap_or(false);

    let is_group = message.get("type").and_then(Value::as_i64) == Some(1);
    let thread_id = js_string(message.get("threadId"), "");
    let msg_id = js_string(data.get("msgId"), "");
    let cli_msg_id = js_string(data.get("cliMsgId"), "");
    let message_id = if !msg_id.is_empty() {
        msg_id
    } else if !cli_msg_id.is_empty() {
        format!("{thread_id}:{cli_msg_id}")
    } else {
        String::new()
    };

    ParsedPersonalInbound {
        account_id: account_id.to_string(),
        thread_id,
        is_group,
        sender_id: js_string(data.get("uidFrom"), ""),
        sender_name: js_string(data.get("dName"), "Người dùng"),
        message_id,
        text: truncate_chars(text, TEXT_LIMIT),
        image_urls,
        mentions_me,
        is_self: is_truthy(message.get("isSelf")),
        raw: data.clone(),
    }
}
