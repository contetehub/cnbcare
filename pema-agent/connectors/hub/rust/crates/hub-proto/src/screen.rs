use std::fmt;

use serde::{Deserialize, Serialize};

use crate::HubProvider;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubAccount {
    pub p: HubProvider,
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default)]
    pub expired: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubConfig {
    pub p: HubProvider,
    pub id: String,
    pub origin: String,
    pub auth_url: String,
    #[serde(default)]
    pub verified: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubTag {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubThread {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
    /// Mili giây unix.
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    #[serde(default)]
    pub unread: bool,
    #[serde(default)]
    pub comment: bool,
    #[serde(default)]
    pub livestream: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post: Option<String>,
    #[serde(default)]
    pub tags: Vec<PemaHubTag>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    In,
    Out,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::In => "in",
            Self::Out => "out",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "in" => Some(Self::In),
            "out" => Some(Self::Out),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubMessage {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    pub direction: Direction,
    /// Mili giây unix.
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default)]
    pub images: Vec<String>,
    #[serde(default)]
    pub can_reply: bool,
    #[serde(default)]
    pub can_private: bool,
    #[serde(default)]
    pub private_sent: bool,
    #[serde(default)]
    pub removed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubChannelLabel {
    pub name: String,
    pub original_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
}

/// Tin nhân viên đã bấm gửi mà nền tảng chưa cho biết kết quả.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubPending {
    pub at: i64,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubConversation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<PemaHubChannelLabel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
    /// Cũ trước, mới sau.
    #[serde(default)]
    pub messages: Vec<PemaHubMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<PemaHubPending>,
}

/// Thân `POST /internal/v1/push-photo`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushPhotoReq {
    #[serde(alias = "account_key")]
    pub account_key: String,
    #[serde(alias = "thread_id")]
    pub thread_id: String,
    #[serde(default, alias = "request_id", skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, alias = "media_id", skip_serializing_if = "Option::is_none")]
    pub media_id: Option<String>,
    #[serde(default, alias = "patient_id", skip_serializing_if = "Option::is_none")]
    pub patient_id: Option<String>,
    #[serde(default, alias = "file_name", skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    pub mime: String,
    #[serde(alias = "data_base64", alias = "imageBase64", alias = "image_base64")]
    pub data_base64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
}

impl fmt::Debug for PushPhotoReq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PushPhotoReq")
            .field("account_key", &self.account_key)
            .field("request_id", &self.request_id)
            .field("mime", &self.mime)
            .field("base64_len", &self.data_base64.len())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushPhotoResp {
    pub ok: bool,
    pub status: String,
    #[serde(alias = "message_id")]
    pub message_id: String,
    #[serde(default, alias = "caption_message_id", skip_serializing_if = "Option::is_none")]
    pub caption_message_id: Option<String>,
    #[serde(default, alias = "media_ref", skip_serializing_if = "Option::is_none")]
    pub media_ref: Option<String>,
    #[serde(default, alias = "sent_bytes")]
    pub sent_bytes: usize,
    /// Ảnh đã gửi nhưng lời kèm thì không.
    #[serde(default, alias = "caption_error", skip_serializing_if = "Option::is_none")]
    pub caption_error: Option<String>,
}

/// Query của `GET /internal/v1/photo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoQuery {
    pub k: String,
    pub id: String,
    pub mid: String,
    pub index: usize,
    pub r#ref: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Photo {
    pub mime: String,
    pub bytes: Vec<u8>,
}

impl fmt::Debug for Photo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Photo")
            .field("mime", &self.mime)
            .field("len", &self.bytes.len())
            .finish()
    }
}
