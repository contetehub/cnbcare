//! Types of the Zalo Bot API (`bot-api.zaloplatforms.com`).
//!
//! Ported from `connectors/zalo/src/zalo_connector/bot/types.py`.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

/// The 5 event kinds a bot receives (webhook documentation).
pub const LOAI_SU_KIEN: &[&str] = &[
    "message.text.received",
    "message.image.received",
    "message.sticker.received",
    "message.voice.received",
    "message.unsupported.received",
];

/// Cap of one message (`sendMessage` documentation: length from 1 to 2000 characters).
pub const TRAN_KY_TU_MOT_TIN: usize = 2000;

/// Flexible optional string type (IDs may arrive as strings, numbers, or booleans).
pub type LooseStr = Option<String>;

/// Deserializes a JSON string, integer, float, or boolean into `Option<String>`.
///
/// Missing fields and `null` become `None`; unexpected types are stringified instead of failing
/// deserialization so a payload shape change from Zalo never drops an entire update.
pub fn deserialize_loose_str<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s),
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(Value::Bool(b)) => Some(b.to_string()),
        Some(other) => Some(other.to_string()),
    })
}

fn deserialize_string_or_default<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(deserialize_loose_str(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ZaloBotFrom {
    #[serde(default, deserialize_with = "deserialize_loose_str")]
    pub id: LooseStr,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub is_bot: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ZaloBotChat {
    #[serde(default, deserialize_with = "deserialize_loose_str")]
    pub id: LooseStr,
    /// `PRIVATE` = direct message, `GROUP` = group.
    #[serde(default)]
    pub chat_type: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ZaloBotMessage {
    #[serde(default, rename = "from", alias = "from_")]
    pub from_: Option<ZaloBotFrom>,
    #[serde(default)]
    pub chat: Option<ZaloBotChat>,
    #[serde(default, deserialize_with = "deserialize_loose_str")]
    pub message_id: LooseStr,
    /// Milliseconds since the epoch (not seconds).
    #[serde(default)]
    pub date: Option<f64>,
    #[serde(default)]
    pub text: Option<String>,
    /// Image path (`photo` in official docs; `photo_url` also accepted).
    #[serde(default)]
    pub photo: Option<String>,
    #[serde(default)]
    pub photo_url: Option<String>,
    #[serde(default)]
    pub caption: Option<String>,
    #[serde(default)]
    pub sticker: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub voice_url: Option<String>,
    #[serde(flatten)]
    pub raw_extra: Map<String, Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ZaloBotUpdate {
    #[serde(default, deserialize_with = "deserialize_string_or_default")]
    pub event_name: String,
    #[serde(default)]
    pub message: Option<ZaloBotMessage>,
}

/// Envelope returned by every Zalo Bot API method.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ZaloBotEnvelope {
    #[serde(default)]
    pub ok: Option<bool>,
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub error: Option<Value>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default, deserialize_with = "deserialize_loose_str")]
    pub error_code: LooseStr,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KetQuaGuiTin {
    #[serde(default, deserialize_with = "deserialize_loose_str")]
    pub message_id: Option<String>,
    #[serde(default)]
    pub date: Option<f64>,
}

/// Accepts both webhook envelopes (`{"ok": true, "result": {"event_name": ..., "message": ...}}`)
/// and direct update objects (`{"event_name": ..., "message": ...}`) returned by polling.
pub fn unwrap_webhook_payload(payload: &Value) -> Result<ZaloBotUpdate, String> {
    let obj = payload
        .as_object()
        .ok_or_else(|| "webhook payload must be a JSON object".to_string())?;
    let target = if !obj.contains_key("event_name") {
        if let Some(result @ Value::Object(_)) = obj.get("result") {
            result
        } else {
            payload
        }
    } else {
        payload
    };
    serde_json::from_value::<ZaloBotUpdate>(target.clone())
        .map_err(|err| format!("invalid ZaloBotUpdate payload: {err}"))
}
