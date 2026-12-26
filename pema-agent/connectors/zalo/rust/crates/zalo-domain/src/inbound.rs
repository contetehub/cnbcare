//! Normalized Zalo inbound message and conversion to agent `InboundMessage` / `ObservedMessage`.

use std::collections::HashMap;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::channels::{InboundMessage, ObservedMessage, Origin, OBSERVE};

pub const THREAD_USER: &str = "user";
pub const THREAD_GROUP: &str = "group";
pub const IMAGE_ONLY: &str = "[gửi một ảnh]";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ZaloInbound {
    pub account_id: String,
    pub thread_id: String,
    pub is_group: bool,
    pub sender_id: String,
    pub sender_name: String,
    pub message_id: String,
    pub text: String,
    #[serde(default)]
    pub image_urls: Vec<String>,
    #[serde(default)]
    pub mentions_me: bool,
    #[serde(default)]
    pub is_self: bool,
    #[serde(default)]
    pub raw: Map<String, Value>,
}

pub fn to_inbound(
    msg: &ZaloInbound,
    extra: Option<&HashMap<String, String>>,
    observe: bool,
) -> InboundMessage {
    let mut text = msg.text.trim().to_string();
    if text.is_empty() && !msg.image_urls.is_empty() {
        text = IMAGE_ONLY.to_string();
    }
    if msg.is_group && !msg.sender_name.is_empty() {
        text = format!("{}: {}", msg.sender_name, text);
    }

    let mut metadata = HashMap::new();
    metadata.insert(
        "thread_type".to_string(),
        if msg.is_group {
            THREAD_GROUP.to_string()
        } else {
            THREAD_USER.to_string()
        },
    );
    let trimmed_sender = msg.sender_name.trim();
    if !trimmed_sender.is_empty() && trimmed_sender != "Người dùng" {
        metadata.insert("sender_name".to_string(), trimmed_sender.to_string());
    }
    if let Some(first_image) = msg.image_urls.first() {
        metadata.insert("image_url".to_string(), first_image.clone());
    }
    if observe {
        metadata.insert(OBSERVE.to_string(), "1".to_string());
    }
    if let Some(extra_map) = extra {
        for (key, value) in extra_map {
            metadata.insert(key.clone(), value.clone());
        }
    }

    InboundMessage {
        channel: String::new(),
        conversation_id: msg.thread_id.clone(),
        user_id: msg.sender_id.clone(),
        message_id: msg.message_id.clone(),
        text,
        metadata,
    }
}

pub fn to_observed(channel: &str, msg: &ZaloInbound, answered: bool) -> Option<ObservedMessage> {
    let trimmed = msg.text.trim();
    let text = if !trimmed.is_empty() {
        trimmed.to_string()
    } else if !msg.image_urls.is_empty() {
        IMAGE_ONLY.to_string()
    } else {
        return None;
    };

    let origin = if msg.is_self {
        Origin::Own
    } else {
        Origin::Inbound
    };

    Some(ObservedMessage {
        channel: channel.to_string(),
        conversation_id: msg.thread_id.clone(),
        sender_id: msg.sender_id.clone(),
        message_id: msg.message_id.clone(),
        text,
        origin,
        is_group: msg.is_group,
        sender_name: msg.sender_name.clone(),
        user_id: String::new(),
        answered: answered && !msg.is_self,
        at: Utc::now(),
        metadata: HashMap::new(),
    })
}
