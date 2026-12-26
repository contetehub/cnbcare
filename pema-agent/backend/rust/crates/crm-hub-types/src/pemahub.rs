//! Channels, inbox and CRM links (camelCase, except the two CRM summaries).

use serde::{Deserialize, Serialize};

wire_enum! {
    pub enum PemaHubProvider {
        Facebook = "facebook",
        Pancake = "pancake",
        Tiktok = "tiktok",
        Zalo = "zalo",
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubChannelLabel {
    pub name: String,
    pub original_name: String,
    pub alias: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubAccount {
    pub p: PemaHubProvider,
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_name: Option<String>,
    pub alias: Option<String>,
    pub expired: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubConfig {
    pub p: PemaHubProvider,
    pub id: String,
    pub origin: String,
    pub auth_url: String,
    pub verified: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubState {
    pub reachable: bool,
    pub setup: bool,
    pub unlocked: bool,
    pub shipping_version: i32,
    pub accounts_count: i32,
    pub accounts: Vec<PemaHubAccount>,
    pub configs: Vec<PemaHubConfig>,
    pub links_count: i32,
    pub public_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One entry of `PemaHubThread.tags`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubThreadTag {
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubThread {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
    /// Unix milliseconds.
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unread: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub livestream: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<PemaHubThreadTag>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubMessage {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// `in` or `out`.
    pub direction: String,
    /// Unix milliseconds.
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_reply: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_private: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_sent: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment_id: Option<String>,
}

/// `PemaHubConversation.pending`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubPendingMessage {
    /// Unix milliseconds.
    pub at: i64,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubConversation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<PemaHubChannelLabel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
    pub messages: Vec<PemaHubMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<PemaHubPendingMessage>,
}

/// `account_key` is `<provider>:<id>`, for example `facebook:fb-sandbox-pema`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubCrmLink {
    pub account_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_name: Option<String>,
    pub thread_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_name: Option<String>,
    pub patient_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patient_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patient_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    pub linked_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubPushRecord {
    pub id: String,
    pub account_key: String,
    pub thread_id: String,
    pub patient_id: String,
    pub media_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    pub status: String,
    pub pushed_at: String,
    pub pema_message_id: Option<String>,
    pub pema_photo_id: Option<String>,
}

/// snake_case on the wire, like the CRM's own appointment.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PemaHubCrmAppointmentSummary {
    pub id: String,
    pub starts_at: String,
    pub duration_min: i32,
    pub status: String,
    pub doctor_id: Option<String>,
    pub room_id: Option<String>,
    pub note: Option<String>,
}

/// snake_case on the wire, like the CRM's own patient.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PemaHubCrmPatientSummary {
    pub id: String,
    pub code: String,
    pub full_name: String,
    pub phone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gender: Option<String>,
    pub doctor_name: Option<String>,
    pub source: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubCrmLinkView {
    pub links: Vec<PemaHubCrmLink>,
    pub patient: Option<PemaHubCrmPatientSummary>,
    pub appointments: Vec<PemaHubCrmAppointmentSummary>,
    pub pushes: Vec<PemaHubPushRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubBookInput {
    pub account_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_name: Option<String>,
    pub thread_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_name: Option<String>,
    pub full_name: String,
    pub phone: String,
    /// `female`, `male`, `other` or `unknown`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gender: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub starts_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_min: Option<i32>,
    #[serde(default)]
    pub doctor_id: Option<String>,
    #[serde(default)]
    pub room_id: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_images: Option<bool>,
    /// Must be `true`: the server refuses anything else.
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubBookResult {
    pub patient: PemaHubCrmPatientSummary,
    pub appointment: PemaHubCrmAppointmentSummary,
    pub synced_media_count: i32,
    pub link: PemaHubCrmLink,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubPushInput {
    pub account_key: String,
    pub thread_id: String,
    pub patient_id: String,
    pub media_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    /// `after`, `before` or `clinical`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    /// Must be `true`: the server refuses anything else.
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubPushResult {
    /// Always `true`.
    pub ok: bool,
    pub push: PemaHubPushRecord,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PemaHubChatHints {
    pub phone: String,
    pub name: String,
    pub need: String,
}
