use std::collections::BTreeMap;
use std::fmt;

use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::engine::DecodePaddingMode;
use base64::{alphabet, Engine as _};
use serde::{Deserialize, Serialize};

use crate::{valid_channel_name, ConnectorKind, HubError, HubResult};

pub const PROTOCOL: u32 = 1;
pub const MAX_ATTACHMENTS: usize = 5;
/// Trần id của Agent (`conversation_id`, `user_id`, `message_id`).
pub const MAX_ID_CHARS: usize = 300;

/// Agent ghép `delivery_id` từ tên kênh, `message_id` (tới 300 ký tự) và số thứ tự phần.
const MAX_DELIVERY_ID_CHARS: usize = 512;
const MAX_FILENAME_CHARS: usize = 255;
const MAX_ATTACHMENT_B64_CHARS: usize = 28_000_000;

const BASE64_ANY_PADDING: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// Thân `PUT /channels/{name}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelRegister {
    pub protocol: u32,
    pub callback_url: String,
    #[serde(default)]
    pub max_text_chars: Option<u32>,
    #[serde(default)]
    pub markdown: bool,
    #[serde(default)]
    pub rules: String,
    #[serde(default)]
    pub disabled_tools: Vec<String>,
    #[serde(default)]
    pub require_role: bool,
}

/// Thân `POST /channels/{name}/inbound`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboundEvent {
    pub conversation_id: String,
    pub user_id: String,
    pub message_id: String,
    pub text: String,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ObservedOrigin {
    Inbound,
    Own,
    Agent,
}

/// Thân `POST /channels/{name}/observed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedEvent {
    pub conversation_id: String,
    #[serde(default)]
    pub sender_id: String,
    pub message_id: String,
    pub text: String,
    pub origin: ObservedOrigin,
    #[serde(default)]
    pub is_group: bool,
    #[serde(default)]
    pub sender_name: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub answered: bool,
    /// ISO 8601.
    #[serde(default)]
    pub at: String,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

/// Thân `POST /channels/{name}/typing`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypingEvent {
    pub conversation_id: String,
}

/// Thân `POST /send` của Agent: `text` là cả câu trả lời, chưa tách.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorSendReq {
    pub delivery_id: String,
    pub channel: String,
    pub conversation_id: String,
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub reply_to: Option<String>,
    pub text: String,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

impl ConnectorSendReq {
    pub fn validate(&self) -> HubResult<()> {
        check_target(&self.delivery_id, &self.channel, &self.conversation_id)
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboundAttachment {
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub data_base64: Option<String>,
    #[serde(default)]
    pub file_path: Option<String>,
    #[serde(default)]
    pub mime_type: Option<String>,
}

impl fmt::Debug for OutboundAttachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutboundAttachment")
            .field("mime_type", &self.mime_type)
            .field("base64_len", &self.data_base64.as_ref().map(String::len))
            .finish_non_exhaustive()
    }
}

impl OutboundAttachment {
    pub fn validate(&self) -> HubResult<()> {
        if self.file_path.as_deref().is_some_and(|p| !p.trim().is_empty()) {
            return Err(HubError::refused(
                "Không nhận tệp đính kèm theo đường dẫn; hãy gửi nội dung tệp.",
            ));
        }
        if self.filename.chars().count() > MAX_FILENAME_CHARS {
            return Err(HubError::invalid("Tên tệp đính kèm quá dài."));
        }
        match self.data_base64.as_deref().map(str::trim) {
            None | Some("") => Err(HubError::invalid("Tệp đính kèm không có nội dung.")),
            Some(data) if data.len() > MAX_ATTACHMENT_B64_CHARS => Err(HubError::new(
                413,
                "TOO_LARGE",
                "Tệp đính kèm quá lớn.",
            )),
            Some(_) => Ok(()),
        }
    }

    pub fn bytes(&self) -> HubResult<Vec<u8>> {
        self.validate()?;
        decode_base64(self.data_base64.as_deref().unwrap_or_default())
    }
}

/// Thân `POST /send-attachment` của Agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorSendAttachmentReq {
    pub delivery_id: String,
    pub channel: String,
    pub conversation_id: String,
    #[serde(default)]
    pub text: String,
    pub attachments: Vec<OutboundAttachment>,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

impl ConnectorSendAttachmentReq {
    pub fn validate(&self) -> HubResult<()> {
        check_target(&self.delivery_id, &self.channel, &self.conversation_id)?;
        if !(1..=MAX_ATTACHMENTS).contains(&self.attachments.len()) {
            return Err(HubError::invalid(format!(
                "Mỗi lần gửi từ 1 đến {MAX_ATTACHMENTS} tệp đính kèm."
            )));
        }
        self.attachments.iter().try_for_each(OutboundAttachment::validate)
    }
}

/// Thân `POST /typing` của Agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorTypingReq {
    pub channel: String,
    pub conversation_id: String,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

/// Trả lời của `/send` và `/send-attachment`: số phần đã nhận vào hàng gửi.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorSendResp {
    pub sent: usize,
}

/// `GET /v1/admin/ui`; đường dẫn tính từ gốc của connector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminUiManifest {
    pub name: String,
    pub script: String,
    #[serde(default)]
    pub styles: Vec<String>,
}

impl AdminUiManifest {
    pub fn for_connector(connector: ConnectorKind) -> Self {
        Self {
            name: connector.as_str().to_string(),
            script: "/ui/client.js".to_string(),
            styles: Vec::new(),
        }
    }
}

/// Nhận base64 chuẩn, có hoặc không đệm, có hoặc không tiền tố `data:<mime>;base64,`.
pub fn decode_base64(data: &str) -> HubResult<Vec<u8>> {
    let invalid = || HubError::invalid("Nội dung tệp không phải base64 hợp lệ.");
    let data = data.trim();
    let payload = if data.starts_with("data:") {
        data.split_once(";base64,").ok_or_else(invalid)?.1
    } else {
        data
    };
    let bytes = if payload.contains(|c: char| c.is_ascii_whitespace()) {
        let compact: String = payload.split_ascii_whitespace().collect();
        BASE64_ANY_PADDING.decode(compact)
    } else {
        BASE64_ANY_PADDING.decode(payload)
    }
    .map_err(|_| invalid())?;
    if bytes.is_empty() {
        return Err(HubError::invalid("Tệp không có nội dung."));
    }
    Ok(bytes)
}

fn check_id(value: &str, max_chars: usize, name: &str) -> HubResult<()> {
    if value.trim().is_empty() || value.contains('\0') || value.chars().count() > max_chars {
        return Err(HubError::invalid(format!("Trường {name} không hợp lệ.")));
    }
    Ok(())
}

fn check_target(delivery_id: &str, channel: &str, conversation_id: &str) -> HubResult<()> {
    check_id(delivery_id, MAX_DELIVERY_ID_CHARS, "delivery_id")?;
    if !valid_channel_name(channel) {
        return Err(HubError::invalid("Trường channel không hợp lệ."));
    }
    check_id(conversation_id, MAX_ID_CHARS, "conversation_id")
}
