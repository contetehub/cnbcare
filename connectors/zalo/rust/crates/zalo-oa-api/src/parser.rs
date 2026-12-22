//! Parser for Zalo Official Account webhook payloads and conversion to [`zalo_domain::ZaloInbound`].

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use zalo_domain::ZaloInbound;

const ATTACHMENT_PLACEHOLDER_TEXT: &str = "[gửi tệp đính kèm]";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OaMediaAttachment {
    pub kind: String,
    pub url: String,
    pub filename: Option<String>,
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ParsedOaWebhook {
    pub event_name: String,
    pub app_id: String,
    pub oa_id: String,
    pub timestamp: String,
    pub sender_id: String,
    pub sender_name: String,
    pub recipient_id: String,
    pub message_id: String,
    pub text: String,
    pub attachments: Vec<OaMediaAttachment>,
    pub is_user_inbound: bool,
    pub raw: Value,
}

/// Extracts the webhook `timestamp` field whether encoded as a string or integer.
pub fn extract_oa_webhook_timestamp(payload: &Value) -> Option<String> {
    let ts = payload.get("timestamp")?;
    match ts {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Value::Number(n) => n
            .as_i64()
            .map(|v| v.to_string())
            .or_else(|| n.as_u64().map(|v| v.to_string())),
        _ => None,
    }
}

/// Age in seconds of a webhook `timestamp` (Zalo sends milliseconds; seconds are read too),
/// negative when it lies in the future. `None` when it is not a number.
pub fn oa_timestamp_age_s(timestamp: &str) -> Option<i64> {
    // As seconds this is the year 5138, as milliseconds 1973.
    const FIRST_MILLIS: i64 = 100_000_000_000;
    let raw = timestamp.trim().parse::<i64>().ok()?;
    let sent_s = if raw >= FIRST_MILLIS { raw / 1000 } else { raw };
    let now_s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())?;
    now_s.checked_sub(sent_s)
}

/// Parses a Zalo Official Account webhook JSON payload into [`ParsedOaWebhook`].
pub fn parse_oa_webhook(_account_id: &str, payload: &Value) -> Result<ParsedOaWebhook, String> {
    if !payload.is_object() {
        return Err("webhook payload must be a JSON object".to_string());
    }

    let event_name = extract_loose_string(payload.get("event_name"))
        .ok_or_else(|| "missing event_name in OA webhook payload".to_string())?;

    let app_id = extract_loose_string(payload.get("app_id")).unwrap_or_default();
    let timestamp = extract_oa_webhook_timestamp(payload).unwrap_or_default();

    let sender_id = extract_loose_string(payload.pointer("/sender/id"))
        .or_else(|| extract_loose_string(payload.pointer("/follower/id")))
        .unwrap_or_default();
    let sender_name = extract_loose_string(payload.pointer("/sender/name"))
        .or_else(|| extract_loose_string(payload.pointer("/sender/display_name")))
        .unwrap_or_default();
    let recipient_id = extract_loose_string(payload.pointer("/recipient/id")).unwrap_or_default();

    let is_user_inbound = event_name.starts_with("user_send_");

    let oa_id = extract_loose_string(payload.get("oa_id"))
        .or_else(|| {
            if event_name.starts_with("oa_send_") {
                non_empty_owned(&sender_id)
            } else if is_user_inbound {
                non_empty_owned(&recipient_id)
            } else {
                non_empty_owned(&recipient_id).or_else(|| non_empty_owned(&sender_id))
            }
        })
        .unwrap_or_default();

    let message_id = extract_loose_string(payload.pointer("/message/msg_id"))
        .or_else(|| extract_loose_string(payload.pointer("/message/message_id")))
        .or_else(|| extract_loose_string(payload.get("msg_id")))
        .or_else(|| extract_loose_string(payload.get("message_id")))
        .unwrap_or_default();

    let text = payload
        .pointer("/message/text")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_default();

    let attachments = parse_attachments(payload.pointer("/message/attachments"));

    Ok(ParsedOaWebhook {
        event_name,
        app_id,
        oa_id,
        timestamp,
        sender_id,
        sender_name,
        recipient_id,
        message_id,
        text,
        attachments,
        is_user_inbound,
        raw: payload.clone(),
    })
}

/// Converts a parsed OA webhook event into a normalized [`ZaloInbound`] for the channel pipeline.
///
/// Returns `None` for non-user-inbound events, missing sender IDs, or payloads carrying neither text
/// nor attachments.
pub fn oa_webhook_to_zalo_inbound(
    account_id: &str,
    parsed: &ParsedOaWebhook,
) -> Option<ZaloInbound> {
    if !parsed.is_user_inbound {
        return None;
    }

    let sender_id = parsed.sender_id.trim();
    if sender_id.is_empty() {
        return None;
    }

    let trimmed_text = parsed.text.trim();
    if trimmed_text.is_empty() && parsed.attachments.is_empty() {
        return None;
    }

    let image_urls: Vec<String> = parsed
        .attachments
        .iter()
        .filter(|att| att.kind.eq_ignore_ascii_case("image"))
        .map(|att| att.url.trim())
        .filter(|url| !url.is_empty())
        .map(str::to_string)
        .collect();

    let has_file_audio_video = parsed.attachments.iter().any(|att| {
        matches!(
            att.kind.to_ascii_lowercase().as_str(),
            "file" | "audio" | "video"
        )
    });

    let text = if !trimmed_text.is_empty() {
        trimmed_text.to_string()
    } else if has_file_audio_video {
        ATTACHMENT_PLACEHOLDER_TEXT.to_string()
    } else {
        String::new()
    };

    let message_id = {
        let trimmed_id = parsed.message_id.trim();
        if !trimmed_id.is_empty() {
            trimmed_id.to_string()
        } else {
            fallback_message_id(account_id, parsed)
        }
    };

    let raw = match &parsed.raw {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };

    Some(ZaloInbound {
        account_id: account_id.to_string(),
        thread_id: sender_id.to_string(),
        is_group: false,
        sender_id: sender_id.to_string(),
        sender_name: parsed.sender_name.trim().to_string(),
        message_id,
        text,
        image_urls,
        mentions_me: false,
        is_self: false,
        raw,
    })
}

fn parse_attachments(value: Option<&Value>) -> Vec<OaMediaAttachment> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };

    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };

        let kind = obj
            .get("type")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "unknown".to_string());

        let payload_obj = obj.get("payload").and_then(Value::as_object);

        let url = payload_obj
            .and_then(|p| extract_loose_string(p.get("url")))
            .or_else(|| {
                if matches!(kind.as_str(), "image" | "gif") {
                    payload_obj.and_then(|p| extract_loose_string(p.get("thumbnail")))
                } else {
                    None
                }
            })
            .or_else(|| extract_loose_string(obj.get("url")))
            .unwrap_or_default();

        if url.is_empty() && kind == "unknown" {
            continue;
        }

        let filename = payload_obj.and_then(|p| {
            extract_loose_string(p.get("name"))
                .or_else(|| extract_loose_string(p.get("filename")))
                .or_else(|| extract_loose_string(p.get("file_name")))
        });

        let mime_type = infer_mime_type(&kind, payload_obj, filename.as_deref());

        out.push(OaMediaAttachment {
            kind,
            url,
            filename,
            mime_type,
        });
    }

    out
}

fn infer_mime_type(
    kind: &str,
    payload_obj: Option<&Map<String, Value>>,
    filename: Option<&str>,
) -> Option<String> {
    if let Some(p) = payload_obj {
        if let Some(explicit) = extract_loose_string(p.get("mime_type"))
            .or_else(|| extract_loose_string(p.get("content_type")))
        {
            return Some(explicit);
        }

        if let Some(file_type) = extract_loose_string(p.get("type")) {
            if file_type.contains('/') {
                return Some(file_type);
            }
            if let Some(mapped) = mime_from_extension(&file_type) {
                return Some(mapped.to_string());
            }
        }
    }

    if let Some(name) = filename {
        if let Some((_, ext)) = name.rsplit_once('.') {
            if let Some(mapped) = mime_from_extension(ext) {
                return Some(mapped.to_string());
            }
        }
    }

    match kind {
        "gif" => Some("image/gif".to_string()),
        _ => None,
    }
}

fn mime_from_extension(ext: &str) -> Option<&'static str> {
    match ext.trim().trim_start_matches('.').to_ascii_lowercase().as_str() {
        "pdf" => Some("application/pdf"),
        "doc" => Some("application/msword"),
        "docx" => Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
        "xls" => Some("application/vnd.ms-excel"),
        "xlsx" => Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
        "ppt" => Some("application/vnd.ms-powerpoint"),
        "pptx" => Some("application/vnd.openxmlformats-officedocument.presentationml.presentation"),
        "csv" => Some("text/csv"),
        "txt" => Some("text/plain"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "png" => Some("image/png"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "mp3" => Some("audio/mpeg"),
        "m4a" => Some("audio/mp4"),
        "ogg" => Some("audio/ogg"),
        "wav" => Some("audio/wav"),
        "mp4" => Some("video/mp4"),
        "zip" => Some("application/zip"),
        _ => None,
    }
}

fn extract_loose_string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn non_empty_owned(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn fallback_message_id(account_id: &str, parsed: &ParsedOaWebhook) -> String {
    let canonical = canonical_json(&parsed.raw);
    let mut hasher = Sha256::new();
    hasher.update(account_id.as_bytes());
    hasher.update(b"\0");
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
