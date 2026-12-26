use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ConnectorKind;

/// `Unknown`: nền tảng không cho biết kết quả, không được tự gửi lại.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboxStatus {
    Queued,
    Sending,
    Sent,
    Failed,
    Unknown,
}

impl OutboxStatus {
    pub const ALL: [Self; 5] = [
        Self::Queued,
        Self::Sending,
        Self::Sent,
        Self::Failed,
        Self::Unknown,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Sending => "sending",
            Self::Sent => "sent",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.as_str() == value)
    }
}

/// Một phần của một lần trả lời trong hàng gửi ra nền tảng.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxRecord {
    pub id: i64,
    pub connector: ConnectorKind,
    pub channel: String,
    pub account_key: String,
    pub conversation_id: String,
    pub delivery_id: String,
    pub part_index: i32,
    pub parts: i32,
    pub text: Option<String>,
    pub media_ref: Option<String>,
    pub user_id: Option<String>,
    pub reply_to: Option<String>,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
    pub status: OutboxStatus,
    pub attempts: i32,
    pub error: Option<String>,
    pub platform_message_id: Option<String>,
    /// Mili giây unix.
    pub created_at: i64,
}
