//! Admin, group management, personal profile/settings, and Zalo Business / Auto-Reply
//! operator tools backed by the signed Zalo connector callback (`POST /actions/execute`):
//! - `zalo_group_admin`: covers all 31 `zca-js` actions in category `groups`.
//! - `zalo_business_profile`: covers all 12 `profile_settings` + 18 `business_autoreply`
//!   actions (30 actions total).

use std::sync::Arc;

use agent_proto::{ToolContext, ToolHandler, ToolNetwork, ToolOutput, ToolSpecMeta};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::connectors::plugin::ConnectorsState;

use super::zalo_actions_core::{
    build_attachment_source_value, check_zalo_operator_caller, clean_opt_str, execute_zalo_action,
    req_str,
};

const MAX_PRODUCT_MEDIA: usize = 5;

const GROUP_ADMIN_ACTIONS: &[&str] = &[
    "getAllGroups",
    "getGroupInfo",
    "getGroupMembersInfo",
    "getGroupChatHistory",
    "createGroup",
    "addUserToGroup",
    "inviteUserToGroups",
    "removeUserFromGroup",
    "leaveGroup",
    "disperseGroup",
    "changeGroupName",
    "changeGroupAvatar",
    "changeGroupOwner",
    "addGroupDeputy",
    "removeGroupDeputy",
    "getGroupBlockedMember",
    "addGroupBlockedMember",
    "removeGroupBlockedMember",
    "getPendingGroupMembers",
    "reviewPendingMemberRequest",
    "enableGroupLink",
    "disableGroupLink",
    "getGroupLinkDetail",
    "getGroupLinkInfo",
    "joinGroupLink",
    "getGroupInviteBoxList",
    "getGroupInviteBoxInfo",
    "joinGroupInviteBox",
    "deleteGroupInviteBox",
    "updateGroupSettings",
    "upgradeGroupToCommunity",
];

const BUSINESS_PROFILE_ACTIONS: &[&str] = &[
    // profile_settings (12)
    "getOwnId",
    "fetchAccountInfo",
    "getSettings",
    "updateSettings",
    "updateProfile",
    "updateProfileBio",
    "updateActiveStatus",
    "updateLang",
    "getAvatarList",
    "changeAccountAvatar",
    "deleteAvatar",
    "reuseAvatar",
    // business_autoreply (18)
    "getBizAccount",
    "getCatalogList",
    "createCatalog",
    "updateCatalog",
    "deleteCatalog",
    "getProductCatalogList",
    "createProductCatalog",
    "updateProductCatalog",
    "deleteProductCatalog",
    "uploadProductPhoto",
    "getQuickMessageList",
    "addQuickMessage",
    "updateQuickMessage",
    "removeQuickMessage",
    "getAutoReplyList",
    "createAutoReply",
    "updateAutoReply",
    "deleteAutoReply",
];

const VALID_UPDATE_SETTINGS_TYPES: &[&str] = &[
    "view_birthday",
    "show_online_status",
    "display_seen_status",
    "receive_message",
    "accept_stranger_call",
    "add_friend_via_phone",
    "add_friend_via_qr",
    "add_friend_via_group",
    "add_friend_via_contact",
    "display_on_recommend_friend",
    "archivedChatStatus",
    "quickMessageStatus",
];

#[derive(Debug, Default, Deserialize)]
struct AttachmentInput {
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    content_base64: Option<String>,
    #[serde(default)]
    content_text: Option<String>,
}

fn attachment_schema(description: &str) -> Value {
    json!({
        "type": "object",
        "description": description,
        "properties": {
            "filename": {
                "type": "string",
                "description": "Tên tệp có đuôi mở rộng hợp lệ (ví dụ: avatar.png, product.jpg)."
            },
            "content_base64": {
                "type": "string",
                "description": "Nội dung tệp mã hóa Base64 (có thể kèm prefix data:...;base64,)."
            },
            "content_text": {
                "type": "string",
                "description": "Nội dung văn bản thuần (tự mã hóa Base64 nếu không truyền content_base64)."
            }
        },
        "required": ["filename"],
        "additionalProperties": false
    })
}

fn build_attachment_from_input(
    att: AttachmentInput,
    field_label: &str,
) -> Result<Value, ToolOutput> {
    let filename = req_str(att.filename, &format!("{field_label}.filename"))?;
    let content_b64 = clean_opt_str(att.content_base64);
    let content_text = att.content_text.filter(|s| !s.is_empty());
    build_attachment_source_value(&filename, content_b64.as_deref(), content_text.as_deref())
}

fn has_flat_attachment(
    flat_filename: &Option<String>,
    flat_b64: &Option<String>,
    flat_text: &Option<String>,
) -> bool {
    flat_filename
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || flat_b64.as_deref().is_some_and(|s| !s.trim().is_empty())
        || flat_text.as_deref().is_some_and(|s| !s.is_empty())
}

fn resolve_required_attachment(
    nested: Option<AttachmentInput>,
    flat_filename: Option<String>,
    flat_b64: Option<String>,
    flat_text: Option<String>,
    field_label: &str,
) -> Result<Value, ToolOutput> {
    if let Some(att) = nested {
        return build_attachment_from_input(att, field_label);
    }
    if has_flat_attachment(&flat_filename, &flat_b64, &flat_text) {
        let filename = req_str(flat_filename, "filename")?;
        let content_b64 = clean_opt_str(flat_b64);
        let content_text = flat_text.filter(|s| !s.is_empty());
        return build_attachment_source_value(
            &filename,
            content_b64.as_deref(),
            content_text.as_deref(),
        );
    }
    Err(ToolOutput::err(format!(
        "Thiếu tệp ảnh bắt buộc '{field_label}' (cần cung cấp '{field_label}' hoặc cặp 'filename' + 'content_base64'/'content_text')."
    )))
}

fn resolve_optional_attachment(
    nested: Option<AttachmentInput>,
    flat_filename: Option<String>,
    flat_b64: Option<String>,
    flat_text: Option<String>,
    field_label: &str,
) -> Result<Option<Value>, ToolOutput> {
    if nested.is_none() && !has_flat_attachment(&flat_filename, &flat_b64, &flat_text) {
        return Ok(None);
    }
    resolve_required_attachment(nested, flat_filename, flat_b64, flat_text, field_label).map(Some)
}

fn collect_non_empty_strings(
    single: Option<String>,
    list: Option<Vec<String>>,
    field_label: &str,
) -> Result<Vec<String>, ToolOutput> {
    let mut out = Vec::new();
    if let Some(items) = list {
        for item in items {
            let trimmed = item.trim();
            if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
                out.push(trimmed.to_string());
            }
        }
    }
    if let Some(one) = clean_opt_str(single) {
        if !out.iter().any(|existing| existing == &one) {
            out.push(one);
        }
    }
    if out.is_empty() {
        return Err(ToolOutput::err(format!(
            "Thiếu danh sách hoặc mã bắt buộc '{field_label}'."
        )));
    }
    Ok(out)
}

fn collect_optional_strings(single: Option<String>, list: Option<Vec<String>>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(items) = list {
        for item in items {
            let trimmed = item.trim();
            if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
                out.push(trimmed.to_string());
            }
        }
    }
    if let Some(one) = clean_opt_str(single) {
        if !out.iter().any(|existing| existing == &one) {
            out.push(one);
        }
    }
    out
}

fn collect_required_i64s(
    single: Option<i64>,
    list: Option<Vec<i64>>,
    field_label: &str,
) -> Result<Vec<i64>, ToolOutput> {
    let mut out = Vec::new();
    if let Some(items) = list {
        for item in items {
            if !out.contains(&item) {
                out.push(item);
            }
        }
    }
    if let Some(one) = single {
        if !out.contains(&one) {
            out.push(one);
        }
    }
    if out.is_empty() {
        return Err(ToolOutput::err(format!(
            "Thiếu mã số nguyên bắt buộc '{field_label}'."
        )));
    }
    Ok(out)
}

fn req_bool(v: Option<bool>, field: &str) -> Result<bool, ToolOutput> {
    v.ok_or_else(|| ToolOutput::err(format!("Thiếu tham số boolean bắt buộc '{field}'.")))
}

fn req_i64(v: Option<i64>, field: &str) -> Result<i64, ToolOutput> {
    v.ok_or_else(|| ToolOutput::err(format!("Thiếu tham số số nguyên bắt buộc '{field}'.")))
}

fn req_str_or_num(v: Option<Value>, field: &str) -> Result<String, ToolOutput> {
    match v {
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Err(ToolOutput::err(format!(
                    "Thiếu tham số bắt buộc '{field}'."
                )))
            } else {
                Ok(trimmed.to_string())
            }
        }
        Some(Value::Number(n)) => Ok(n.to_string()),
        _ => Err(ToolOutput::err(format!(
            "Thiếu hoặc sai kiểu tham số bắt buộc '{field}' (cần chuỗi hoặc số)."
        ))),
    }
}

fn parse_opt_i64_value(v: Option<Value>, field: &str) -> Result<Option<i64>, ToolOutput> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_i64()
            .ok_or_else(|| ToolOutput::err(format!("Tham số '{field}' phải là số nguyên.")))
            .map(Some),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                trimmed
                    .parse::<i64>()
                    .map(Some)
                    .map_err(|_| ToolOutput::err(format!("Tham số '{field}' phải là số nguyên.")))
            }
        }
        _ => Err(ToolOutput::err(format!(
            "Tham số '{field}' phải là số nguyên."
        ))),
    }
}

fn parse_opt_str_value(v: Option<Value>, field: &str) -> Result<Option<String>, ToolOutput> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_string()))
            }
        }
        Some(Value::Number(n)) => Ok(Some(n.to_string())),
        _ => Err(ToolOutput::err(format!(
            "Tham số '{field}' phải là chuỗi hoặc số."
        ))),
    }
}

// ============================================================================
// 1. ZaloGroupAdminTool (`zalo_group_admin`) — 31 actions in category `groups`
// ============================================================================

#[derive(Debug, Default, Deserialize)]
struct GroupSettingsInput {
    #[serde(default, alias = "blockName")]
    block_name: Option<bool>,
    #[serde(default, alias = "signAdminMsg")]
    sign_admin_msg: Option<bool>,
    #[serde(default, alias = "setTopicOnly")]
    set_topic_only: Option<bool>,
    #[serde(default, alias = "enableMsgHistory")]
    enable_msg_history: Option<bool>,
    #[serde(default, alias = "joinAppr")]
    join_appr: Option<bool>,
    #[serde(default, alias = "lockCreatePost")]
    lock_create_post: Option<bool>,
    #[serde(default, alias = "lockCreatePoll")]
    lock_create_poll: Option<bool>,
    #[serde(default, alias = "lockSendMsg")]
    lock_send_msg: Option<bool>,
    #[serde(default, alias = "lockViewMember")]
    lock_view_member: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct GroupAdminArgs {
    #[serde(default)]
    action: String,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    proactive: Option<bool>,
    #[serde(default)]
    raw_args: Option<Vec<Value>>,

    #[serde(default, alias = "groupId")]
    group_id: Option<String>,
    #[serde(default, alias = "groupIds")]
    group_ids: Option<Vec<String>>,
    #[serde(default, alias = "memberId")]
    member_id: Option<String>,
    #[serde(default, alias = "memberIds", alias = "members")]
    member_ids: Option<Vec<String>>,
    #[serde(default, alias = "userId")]
    user_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    count: Option<u32>,
    #[serde(default)]
    page: Option<u32>,
    #[serde(default)]
    mpage: Option<u32>,
    #[serde(default)]
    mcount: Option<u32>,
    #[serde(default, alias = "invPerPage")]
    inv_per_page: Option<u32>,
    #[serde(default, alias = "memberPage")]
    member_page: Option<u32>,
    #[serde(default)]
    silent: Option<bool>,
    #[serde(default, alias = "isApprove")]
    is_approve: Option<bool>,
    #[serde(default, alias = "blockFutureInvite")]
    block_future_invite: Option<bool>,
    #[serde(default)]
    link: Option<String>,

    #[serde(default, alias = "avatarSource")]
    avatar: Option<AttachmentInput>,
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    content_base64: Option<String>,
    #[serde(default)]
    content_text: Option<String>,

    #[serde(default, alias = "options")]
    settings: Option<GroupSettingsInput>,
    #[serde(default, alias = "blockName")]
    block_name: Option<bool>,
    #[serde(default, alias = "signAdminMsg")]
    sign_admin_msg: Option<bool>,
    #[serde(default, alias = "setTopicOnly")]
    set_topic_only: Option<bool>,
    #[serde(default, alias = "enableMsgHistory")]
    enable_msg_history: Option<bool>,
    #[serde(default, alias = "joinAppr")]
    join_appr: Option<bool>,
    #[serde(default, alias = "lockCreatePost")]
    lock_create_post: Option<bool>,
    #[serde(default, alias = "lockCreatePoll")]
    lock_create_poll: Option<bool>,
    #[serde(default, alias = "lockSendMsg")]
    lock_send_msg: Option<bool>,
    #[serde(default, alias = "lockViewMember")]
    lock_view_member: Option<bool>,
}

/// `zalo_group_admin` tool handler covering all 31 `zca-js` actions in category `groups`.
pub struct ZaloGroupAdminTool {
    state: Arc<ConnectorsState>,
    spec: ToolSpecMeta,
}

impl ZaloGroupAdminTool {
    pub fn new(state: Arc<ConnectorsState>) -> Self {
        let spec = ToolSpecMeta {
            name: "zalo_group_admin".to_string(),
            description: "Quản trị toàn diện nhóm Zalo (31 hàm thuộc category groups của zca-js): tra cứu nhóm/thành viên/lịch sử chat, tạo nhóm, thêm/mời/xóa thành viên, rời/giải tán nhóm, đổi tên/ảnh đại diện/trưởng nhóm, phó nhóm, thành viên bị chặn, duyệt yêu cầu tham gia, bật/tắt/xem/tham gia link mời, hộp thư lời mời, cài đặt quyền nhóm và nâng cấp lên cộng đồng. Hỗ trợ truyền trực tiếp raw_args nếu cần.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": GROUP_ADMIN_ACTIONS,
                        "description": "Tên hàm zca-js thuộc nhóm groups cần thực thi."
                    },
                    "account_id": {
                        "type": "string",
                        "description": "Mã tài khoản Zalo cá nhân (tùy chọn nếu chỉ có 1 tài khoản đang chạy)."
                    },
                    "proactive": {
                        "type": "boolean",
                        "description": "Cờ gửi chủ động cho các hành động kind=send (createGroup, addUserToGroup, inviteUserToGroups; mặc định true cho 3 hành động này)."
                    },
                    "raw_args": {
                        "type": "array",
                        "description": "Mảng tham số vị trí gốc truyền thẳng sang zca-js (bỏ qua ánh xạ trường thân thiện nếu có)."
                    },
                    "group_id": {
                        "type": "string",
                        "description": "Mã nhóm Zalo (groupId) cho các tác vụ trên 1 nhóm."
                    },
                    "group_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Danh sách mã nhóm Zalo (cho getGroupInfo, inviteUserToGroups, deleteGroupInviteBox)."
                    },
                    "member_id": {
                        "type": "string",
                        "description": "Mã thành viên Zalo (cho changeGroupOwner hoặc thao tác 1 thành viên)."
                    },
                    "member_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Danh sách mã thành viên (cho createGroup, getGroupMembersInfo, addUserToGroup, removeUserFromGroup, addGroupDeputy, removeGroupDeputy, addGroupBlockedMember, removeGroupBlockedMember, reviewPendingMemberRequest)."
                    },
                    "user_id": {
                        "type": "string",
                        "description": "Mã người dùng Zalo (cho inviteUserToGroups)."
                    },
                    "name": {
                        "type": "string",
                        "description": "Tên nhóm (cho createGroup, changeGroupName)."
                    },
                    "count": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Số lượng bản ghi mỗi trang (cho getGroupChatHistory, getGroupBlockedMember)."
                    },
                    "page": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Số trang (cho getGroupBlockedMember, getGroupInviteBoxList)."
                    },
                    "mpage": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Trang danh sách thành viên trong hộp thư lời mời (cho getGroupInviteBoxList, getGroupInviteBoxInfo)."
                    },
                    "mcount": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Số lượng thành viên trả về trong hộp thư lời mời (cho getGroupInviteBoxList, getGroupInviteBoxInfo)."
                    },
                    "inv_per_page": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Số lời mời mỗi trang (cho getGroupInviteBoxList)."
                    },
                    "member_page": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Trang thành viên khi xem trước link nhóm (cho getGroupLinkInfo)."
                    },
                    "silent": {
                        "type": "boolean",
                        "description": "Rời nhóm im lặng hay không (cho leaveGroup)."
                    },
                    "is_approve": {
                        "type": "boolean",
                        "description": "true để phê duyệt, false để từ chối yêu cầu tham gia nhóm (cho reviewPendingMemberRequest)."
                    },
                    "block_future_invite": {
                        "type": "boolean",
                        "description": "Chặn lời mời lại từ nhóm đó trong tương lai (cho deleteGroupInviteBox)."
                    },
                    "link": {
                        "type": "string",
                        "description": "Đường dẫn mời tham gia nhóm Zalo (cho getGroupLinkInfo, joinGroupLink)."
                    },
                    "avatar": attachment_schema("Ảnh đại diện nhóm cho changeGroupAvatar hoặc tùy chọn khi createGroup."),
                    "filename": {
                        "type": "string",
                        "description": "Tên tệp ảnh đại diện dạng phẳng thay cho object avatar (cho changeGroupAvatar, createGroup)."
                    },
                    "content_base64": {
                        "type": "string",
                        "description": "Dữ liệu Base64 của ảnh đại diện dạng phẳng (cho changeGroupAvatar, createGroup)."
                    },
                    "content_text": {
                        "type": "string",
                        "description": "Nội dung văn bản thay thế Base64 cho tệp đính kèm dạng phẳng."
                    },
                    "settings": {
                        "type": "object",
                        "description": "Tùy chọn quyền và cài đặt nhóm cho updateGroupSettings.",
                        "properties": {
                            "block_name": { "type": "boolean", "description": "Khóa không cho thành viên đổi tên/ảnh nhóm." },
                            "sign_admin_msg": { "type": "boolean", "description": "Đánh dấu nổi bật tin nhắn trưởng/phó nhóm." },
                            "set_topic_only": { "type": "boolean", "description": "Chỉ cho phép trưởng/phó nhóm ghim tin nhắn, ghi chú, bình chọn." },
                            "enable_msg_history": { "type": "boolean", "description": "Cho phép thành viên mới xem tin nhắn gần nhất." },
                            "join_appr": { "type": "boolean", "description": "Bật chế độ phê duyệt thành viên mới." },
                            "lock_create_post": { "type": "boolean", "description": "Khóa thành viên tạo ghi chú/nhắc hẹn." },
                            "lock_create_poll": { "type": "boolean", "description": "Khóa thành viên tạo bình chọn." },
                            "lock_send_msg": { "type": "boolean", "description": "Khóa thành viên gửi tin nhắn." },
                            "lock_view_member": { "type": "boolean", "description": "Ẩn danh sách toàn bộ thành viên (chỉ áp dụng cộng đồng)." }
                        },
                        "additionalProperties": false
                    },
                    "block_name": { "type": "boolean", "description": "Cờ phẳng cho updateGroupSettings.blockName." },
                    "sign_admin_msg": { "type": "boolean", "description": "Cờ phẳng cho updateGroupSettings.signAdminMsg." },
                    "set_topic_only": { "type": "boolean", "description": "Cờ phẳng cho updateGroupSettings.setTopicOnly." },
                    "enable_msg_history": { "type": "boolean", "description": "Cờ phẳng cho updateGroupSettings.enableMsgHistory." },
                    "join_appr": { "type": "boolean", "description": "Cờ phẳng cho updateGroupSettings.joinAppr." },
                    "lock_create_post": { "type": "boolean", "description": "Cờ phẳng cho updateGroupSettings.lockCreatePost." },
                    "lock_create_poll": { "type": "boolean", "description": "Cờ phẳng cho updateGroupSettings.lockCreatePoll." },
                    "lock_send_msg": { "type": "boolean", "description": "Cờ phẳng cho updateGroupSettings.lockSendMsg." },
                    "lock_view_member": { "type": "boolean", "description": "Cờ phẳng cho updateGroupSettings.lockViewMember." }
                },
                "required": ["action"],
                "additionalProperties": false
            }),
            timeout_s: 35.0,
            max_result_chars: 24000,
            read_only: false,
            prompt_args: vec![],
            network: ToolNetwork::Internal,
        };
        Self { state, spec }
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolOutput> {
        let _ = check_zalo_operator_caller(&self.state, ctx, None).await?;

        let mut parsed: GroupAdminArgs = serde_json::from_value(args).map_err(|err| {
            ToolOutput::err(format!("Tham số zalo_group_admin không hợp lệ: {err}"))
        })?;

        let action = parsed.action.trim().to_string();
        if !GROUP_ADMIN_ACTIONS.contains(&action.as_str()) {
            return Err(ToolOutput::err(format!(
                "Hành động '{action}' không thuộc danh sách 31 hàm quản trị nhóm của zalo_group_admin."
            )));
        }

        let account_id = clean_opt_str(parsed.account_id.take());
        let proactive = parsed.proactive.unwrap_or_else(|| {
            matches!(
                action.as_str(),
                "createGroup" | "addUserToGroup" | "inviteUserToGroups"
            )
        });

        let zca_args = if let Some(raw) = parsed.raw_args.take() {
            raw
        } else {
            build_group_admin_args(&action, parsed)?
        };

        Ok(execute_zalo_action(
            &self.state,
            account_id.as_deref(),
            &action,
            zca_args,
            proactive,
        )
        .await)
    }
}

fn build_group_admin_args(action: &str, p: GroupAdminArgs) -> Result<Vec<Value>, ToolOutput> {
    match action {
        "getAllGroups" => Ok(vec![]),

        "getGroupInfo" => {
            let group_ids = collect_non_empty_strings(p.group_id, p.group_ids, "group_id/group_ids")?;
            Ok(vec![json!(group_ids)])
        }

        "getGroupMembersInfo" => {
            let member_ids = collect_non_empty_strings(
                p.member_id.or(p.user_id),
                p.member_ids,
                "member_id/member_ids",
            )?;
            Ok(vec![json!(member_ids)])
        }

        "getGroupChatHistory" => {
            let group_id = req_str(p.group_id, "group_id")?;
            let mut out = vec![json!(group_id)];
            if let Some(count) = p.count {
                out.push(json!(count));
            }
            Ok(out)
        }

        "createGroup" => {
            let members = collect_non_empty_strings(
                p.member_id.or(p.user_id),
                p.member_ids,
                "member_ids",
            )?;
            let mut opts = Map::new();
            opts.insert("members".to_string(), json!(members));
            if let Some(name) = clean_opt_str(p.name) {
                opts.insert("name".to_string(), json!(name));
            }
            if let Some(avatar_val) = resolve_optional_attachment(
                p.avatar,
                p.filename,
                p.content_base64,
                p.content_text,
                "avatar",
            )? {
                opts.insert("avatarSource".to_string(), avatar_val);
            }
            Ok(vec![Value::Object(opts)])
        }

        "addUserToGroup" => {
            let members =
                collect_non_empty_strings(p.member_id.or(p.user_id), p.member_ids, "member_id/member_ids")?;
            let group_id = req_str(p.group_id, "group_id")?;
            Ok(vec![json!(members), json!(group_id)])
        }

        "inviteUserToGroups" => {
            let user_id = req_str(p.user_id.or(p.member_id), "user_id")?;
            let group_ids = collect_non_empty_strings(p.group_id, p.group_ids, "group_id/group_ids")?;
            Ok(vec![json!(user_id), json!(group_ids)])
        }

        "removeUserFromGroup" => {
            let members =
                collect_non_empty_strings(p.member_id.or(p.user_id), p.member_ids, "member_id/member_ids")?;
            let group_id = req_str(p.group_id, "group_id")?;
            Ok(vec![json!(members), json!(group_id)])
        }

        "leaveGroup" => {
            let group_id = req_str(p.group_id, "group_id")?;
            let mut out = vec![json!(group_id)];
            if let Some(silent) = p.silent {
                out.push(json!(silent));
            }
            Ok(out)
        }

        "disperseGroup"
        | "getPendingGroupMembers"
        | "enableGroupLink"
        | "disableGroupLink"
        | "getGroupLinkDetail"
        | "joinGroupInviteBox"
        | "upgradeGroupToCommunity" => {
            let group_id = req_str(p.group_id, "group_id")?;
            Ok(vec![json!(group_id)])
        }

        "changeGroupName" => {
            let name = req_str(p.name, "name")?;
            let group_id = req_str(p.group_id, "group_id")?;
            Ok(vec![json!(name), json!(group_id)])
        }

        "changeGroupAvatar" => {
            let avatar_val = resolve_required_attachment(
                p.avatar,
                p.filename,
                p.content_base64,
                p.content_text,
                "avatar",
            )?;
            let group_id = req_str(p.group_id, "group_id")?;
            Ok(vec![avatar_val, json!(group_id)])
        }

        "changeGroupOwner" => {
            let member_id = req_str(p.member_id.or(p.user_id), "member_id")?;
            let group_id = req_str(p.group_id, "group_id")?;
            Ok(vec![json!(member_id), json!(group_id)])
        }

        "addGroupDeputy"
        | "removeGroupDeputy"
        | "addGroupBlockedMember"
        | "removeGroupBlockedMember" => {
            let members =
                collect_non_empty_strings(p.member_id.or(p.user_id), p.member_ids, "member_id/member_ids")?;
            let group_id = req_str(p.group_id, "group_id")?;
            Ok(vec![json!(members), json!(group_id)])
        }

        "getGroupBlockedMember" => {
            let group_id = req_str(p.group_id, "group_id")?;
            let mut payload = Map::new();
            if let Some(page) = p.page {
                payload.insert("page".to_string(), json!(page));
            }
            if let Some(count) = p.count {
                payload.insert("count".to_string(), json!(count));
            }
            Ok(vec![Value::Object(payload), json!(group_id)])
        }

        "reviewPendingMemberRequest" => {
            let members =
                collect_non_empty_strings(p.member_id.or(p.user_id), p.member_ids, "member_id/member_ids")?;
            let is_approve = req_bool(p.is_approve, "is_approve")?;
            let group_id = req_str(p.group_id, "group_id")?;
            Ok(vec![
                json!({
                    "members": members,
                    "isApprove": is_approve,
                }),
                json!(group_id),
            ])
        }

        "getGroupLinkInfo" => {
            let link = req_str(p.link, "link")?;
            let mut payload = Map::new();
            payload.insert("link".to_string(), json!(link));
            if let Some(member_page) = p.member_page.or(p.page) {
                payload.insert("memberPage".to_string(), json!(member_page));
            }
            Ok(vec![Value::Object(payload)])
        }

        "joinGroupLink" => {
            let link = req_str(p.link, "link")?;
            Ok(vec![json!(link)])
        }

        "getGroupInviteBoxList" => {
            let mut payload = Map::new();
            if let Some(mpage) = p.mpage {
                payload.insert("mpage".to_string(), json!(mpage));
            }
            if let Some(page) = p.page {
                payload.insert("page".to_string(), json!(page));
            }
            if let Some(inv_per_page) = p.inv_per_page {
                payload.insert("invPerPage".to_string(), json!(inv_per_page));
            }
            if let Some(mcount) = p.mcount {
                payload.insert("mcount".to_string(), json!(mcount));
            }
            if payload.is_empty() {
                Ok(vec![])
            } else {
                Ok(vec![Value::Object(payload)])
            }
        }

        "getGroupInviteBoxInfo" => {
            let group_id = req_str(p.group_id, "group_id")?;
            let mut payload = Map::new();
            payload.insert("groupId".to_string(), json!(group_id));
            if let Some(mpage) = p.mpage {
                payload.insert("mpage".to_string(), json!(mpage));
            }
            if let Some(mcount) = p.mcount {
                payload.insert("mcount".to_string(), json!(mcount));
            }
            Ok(vec![Value::Object(payload)])
        }

        "deleteGroupInviteBox" => {
            let group_ids = collect_non_empty_strings(p.group_id, p.group_ids, "group_id/group_ids")?;
            let mut out = vec![json!(group_ids)];
            if let Some(block) = p.block_future_invite {
                out.push(json!(block));
            }
            Ok(out)
        }

        "updateGroupSettings" => {
            let group_id = req_str(p.group_id, "group_id")?;
            let nested = p.settings.unwrap_or_default();
            let mut opts = Map::new();
            if let Some(v) = nested.block_name.or(p.block_name) {
                opts.insert("blockName".to_string(), json!(v));
            }
            if let Some(v) = nested.sign_admin_msg.or(p.sign_admin_msg) {
                opts.insert("signAdminMsg".to_string(), json!(v));
            }
            if let Some(v) = nested.set_topic_only.or(p.set_topic_only) {
                opts.insert("setTopicOnly".to_string(), json!(v));
            }
            if let Some(v) = nested.enable_msg_history.or(p.enable_msg_history) {
                opts.insert("enableMsgHistory".to_string(), json!(v));
            }
            if let Some(v) = nested.join_appr.or(p.join_appr) {
                opts.insert("joinAppr".to_string(), json!(v));
            }
            if let Some(v) = nested.lock_create_post.or(p.lock_create_post) {
                opts.insert("lockCreatePost".to_string(), json!(v));
            }
            if let Some(v) = nested.lock_create_poll.or(p.lock_create_poll) {
                opts.insert("lockCreatePoll".to_string(), json!(v));
            }
            if let Some(v) = nested.lock_send_msg.or(p.lock_send_msg) {
                opts.insert("lockSendMsg".to_string(), json!(v));
            }
            if let Some(v) = nested.lock_view_member.or(p.lock_view_member) {
                opts.insert("lockViewMember".to_string(), json!(v));
            }
            if opts.is_empty() {
                return Err(ToolOutput::err(
                    "Cần cung cấp ít nhất một tùy chọn cài đặt nhóm trong 'settings' hoặc các cờ boolean tương ứng cho updateGroupSettings.",
                ));
            }
            Ok(vec![Value::Object(opts), json!(group_id)])
        }

        _ => Err(ToolOutput::err(format!(
            "Hành động '{action}' không được hỗ trợ bởi zalo_group_admin."
        ))),
    }
}

#[async_trait]
impl ToolHandler for ZaloGroupAdminTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        match self.execute(args, ctx).await {
            Ok(out) | Err(out) => out,
        }
    }
}

// ============================================================================
// 2. ZaloBusinessProfileTool (`zalo_business_profile`)
//    — 12 `profile_settings` + 18 `business_autoreply` actions (30 total)
// ============================================================================

#[derive(Debug, Default, Deserialize)]
struct ProfileUpdateInput {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    dob: Option<String>,
    #[serde(default)]
    gender: Option<u8>,
}

#[derive(Debug, Default, Deserialize)]
struct BizProfileInput {
    #[serde(default)]
    cate: Option<u8>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    address: Option<String>,
    #[serde(default)]
    website: Option<String>,
    #[serde(default)]
    email: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct BusinessProfileArgs {
    #[serde(default)]
    action: String,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    proactive: Option<bool>,
    #[serde(default)]
    raw_args: Option<Vec<Value>>,

    // profile_settings fields
    #[serde(default, alias = "type", alias = "settingType")]
    setting_type: Option<String>,
    #[serde(default, alias = "value", alias = "settingValue")]
    setting_value: Option<i64>,
    #[serde(default)]
    profile: Option<ProfileUpdateInput>,
    #[serde(default)]
    biz: Option<BizProfileInput>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    dob: Option<String>,
    #[serde(default)]
    gender: Option<u8>,
    #[serde(default, alias = "bio")]
    status: Option<String>,
    #[serde(default)]
    active: Option<bool>,
    #[serde(default, alias = "lang")]
    language: Option<String>,
    #[serde(default)]
    count: Option<u32>,
    #[serde(default)]
    page: Option<u32>,
    #[serde(default, alias = "photoId")]
    photo_id: Option<String>,
    #[serde(default, alias = "photoIds")]
    photo_ids: Option<Vec<String>>,

    // business_autoreply fields
    #[serde(default, alias = "friendId", alias = "user_id", alias = "userId")]
    friend_id: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
    #[serde(default, alias = "lastProductId")]
    last_product_id: Option<Value>,
    #[serde(default, alias = "versionCatalog")]
    version_catalog: Option<i64>,
    #[serde(default, alias = "catalogId")]
    catalog_id: Option<String>,
    #[serde(default, alias = "catalogName")]
    catalog_name: Option<String>,
    #[serde(default, alias = "productId")]
    product_id: Option<String>,
    #[serde(default, alias = "productIds")]
    product_ids: Option<Vec<String>>,
    #[serde(default, alias = "productName")]
    product_name: Option<String>,
    #[serde(default)]
    price: Option<Value>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default, alias = "createTime")]
    create_time: Option<i64>,
    #[serde(default, alias = "productPhotos")]
    product_photos: Option<Vec<String>>,
    #[serde(default)]
    files: Option<Vec<AttachmentInput>>,
    #[serde(default)]
    file: Option<AttachmentInput>,
    #[serde(default, alias = "avatarSource")]
    avatar: Option<AttachmentInput>,
    #[serde(default)]
    media: Option<AttachmentInput>,
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    content_base64: Option<String>,
    #[serde(default)]
    content_text: Option<String>,

    // quick messages
    #[serde(default)]
    keyword: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default, alias = "itemId")]
    item_id: Option<i64>,
    #[serde(default, alias = "itemIds")]
    item_ids: Option<Vec<i64>>,

    // auto replies
    #[serde(default, alias = "id")]
    auto_reply_id: Option<i64>,
    #[serde(default)]
    content: Option<String>,
    #[serde(default, alias = "isEnable", alias = "enable")]
    is_enable: Option<bool>,
    #[serde(default, alias = "startTime")]
    start_time: Option<i64>,
    #[serde(default, alias = "endTime")]
    end_time: Option<i64>,
    #[serde(default)]
    scope: Option<u8>,
    #[serde(default)]
    uid: Option<String>,
    #[serde(default)]
    uids: Option<Vec<String>>,
}

/// `zalo_business_profile` tool handler covering all 12 `profile_settings` and
/// 18 `business_autoreply` actions in `zca-catalog.ts` (30 actions total).
pub struct ZaloBusinessProfileTool {
    state: Arc<ConnectorsState>,
    spec: ToolSpecMeta,
}

impl ZaloBusinessProfileTool {
    pub fn new(state: Arc<ConnectorsState>) -> Self {
        let spec = ToolSpecMeta {
            name: "zalo_business_profile".to_string(),
            description: "Quản lý hồ sơ cá nhân, quyền riêng tư và toàn bộ tính năng Zalo Business / Trả lời tự động (30 hàm thuộc profile_settings và business_autoreply của zca-js): getOwnId, fetchAccountInfo, getSettings, updateSettings, updateProfile, updateProfileBio, updateActiveStatus, updateLang, getAvatarList, changeAccountAvatar, deleteAvatar, reuseAvatar, getBizAccount, danh mục & sản phẩm (Catalog/ProductCatalog/uploadProductPhoto), tin nhắn nhanh (QuickMessage) và kịch bản trả lời tự động (AutoReply). Hỗ trợ truyền trực tiếp raw_args nếu cần.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": BUSINESS_PROFILE_ACTIONS,
                        "description": "Tên hàm zca-js thuộc nhóm profile_settings hoặc business_autoreply cần thực thi."
                    },
                    "account_id": {
                        "type": "string",
                        "description": "Mã tài khoản Zalo cá nhân (tùy chọn)."
                    },
                    "proactive": {
                        "type": "boolean",
                        "description": "Cờ gửi chủ động (tùy chọn, mặc định false)."
                    },
                    "raw_args": {
                        "type": "array",
                        "description": "Mảng tham số vị trí gốc truyền thẳng sang zca-js (bỏ qua ánh xạ trường thân thiện nếu có)."
                    },
                    "setting_type": {
                        "type": "string",
                        "enum": VALID_UPDATE_SETTINGS_TYPES,
                        "description": "Tên mục cài đặt cho updateSettings."
                    },
                    "setting_value": {
                        "type": "integer",
                        "description": "Giá trị số cho updateSettings (ví dụ 0=tắt, 1=bật; riêng receive_message: 1/2, accept_stranger_call: 2/3/4, view_birthday: 0/1/2)."
                    },
                    "profile": {
                        "type": "object",
                        "description": "Thông tin hồ sơ cá nhân cho updateProfile.",
                        "properties": {
                            "name": { "type": "string", "description": "Tên hiển thị." },
                            "dob": { "type": "string", "description": "Ngày sinh định dạng YYYY-MM-DD." },
                            "gender": { "type": "integer", "enum": [0, 1], "description": "Giới tính (0=Nam, 1=Nữ)." }
                        },
                        "required": ["name", "dob", "gender"],
                        "additionalProperties": false
                    },
                    "biz": {
                        "type": "object",
                        "description": "Thông tin Zalo Business tùy chọn cho updateProfile (với tài khoản Business nên truyền cate để tránh bị xóa danh mục).",
                        "properties": {
                            "cate": { "type": "integer", "minimum": 0, "maximum": 14, "description": "Mã ngành kinh doanh BusinessCategory (0..14)." },
                            "description": { "type": "string", "description": "Mô tả doanh nghiệp." },
                            "address": { "type": "string", "description": "Địa chỉ kinh doanh." },
                            "website": { "type": "string", "description": "Trang web." },
                            "email": { "type": "string", "description": "Email liên hệ." }
                        },
                        "additionalProperties": false
                    },
                    "name": { "type": "string", "description": "Tên hiển thị dạng phẳng cho updateProfile (nếu không truyền object profile)." },
                    "dob": { "type": "string", "description": "Ngày sinh YYYY-MM-DD dạng phẳng cho updateProfile." },
                    "gender": { "type": "integer", "enum": [0, 1], "description": "Giới tính (0=Nam, 1=Nữ) dạng phẳng cho updateProfile." },
                    "status": { "type": "string", "description": "Dòng tiểu sử/trạng thái trang cá nhân cho updateProfileBio." },
                    "active": { "type": "boolean", "description": "Bật/tắt trạng thái đang hoạt động cho updateActiveStatus." },
                    "language": {
                        "type": "string",
                        "enum": ["VI", "EN"],
                        "description": "Ngôn ngữ giao diện cho updateLang (VI hoặc EN)."
                    },
                    "count": { "type": "integer", "minimum": 1, "description": "Số lượng ảnh trả về cho getAvatarList (mặc định 50)." },
                    "page": { "type": "integer", "minimum": 0, "description": "Số trang cho getAvatarList (mặc định 1), getCatalogList / getProductCatalogList (mặc định 0)." },
                    "photo_id": { "type": "string", "description": "Mã ảnh đại diện cho reuseAvatar hoặc deleteAvatar." },
                    "photo_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Danh sách mã ảnh đại diện cần xóa cho deleteAvatar."
                    },
                    "friend_id": { "type": "string", "description": "Mã người dùng Zalo cần tra cứu tài khoản Business cho getBizAccount." },
                    "limit": { "type": "integer", "minimum": 1, "description": "Giới hạn số lượng mục cho getCatalogList / getProductCatalogList." },
                    "last_product_id": {
                        "description": "Con trỏ phân trang (số nguyên cho getCatalogList; chuỗi cho getProductCatalogList)."
                    },
                    "version_catalog": { "type": "integer", "description": "Phiên bản danh mục cho getProductCatalogList." },
                    "catalog_id": { "type": "string", "description": "Mã danh mục sản phẩm/dịch vụ Zalo Business." },
                    "catalog_name": { "type": "string", "description": "Tên danh mục sản phẩm/dịch vụ (cho createCatalog, updateCatalog)." },
                    "product_id": { "type": "string", "description": "Mã sản phẩm (cho updateProductCatalog hoặc deleteProductCatalog)." },
                    "product_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Danh sách mã sản phẩm cần xóa (cho deleteProductCatalog)."
                    },
                    "product_name": { "type": "string", "description": "Tên sản phẩm/dịch vụ (cho createProductCatalog, updateProductCatalog)." },
                    "price": {
                        "description": "Giá sản phẩm/dịch vụ (chuỗi hoặc số, ví dụ \"500000\", cho createProductCatalog, updateProductCatalog)."
                    },
                    "description": { "type": "string", "description": "Mô tả sản phẩm/dịch vụ (cho createProductCatalog, updateProductCatalog)." },
                    "create_time": { "type": "integer", "description": "Timestamp tạo sản phẩm (ms) bắt buộc cho updateProductCatalog." },
                    "product_photos": {
                        "type": "array",
                        "items": { "type": "string" },
                        "maxItems": 5,
                        "description": "Danh sách tối đa 5 URL ảnh sản phẩm (lấy từ uploadProductPhoto) cho createProductCatalog / updateProductCatalog."
                    },
                    "files": {
                        "type": "array",
                        "maxItems": 5,
                        "items": attachment_schema("Ảnh sản phẩm đính kèm (tối đa 5 ảnh)."),
                        "description": "Danh sách tối đa 5 ảnh tải lên kèm sản phẩm cho createProductCatalog / updateProductCatalog."
                    },
                    "file": attachment_schema("Tệp ảnh sản phẩm cho uploadProductPhoto."),
                    "avatar": attachment_schema("Tệp ảnh đại diện tài khoản cho changeAccountAvatar."),
                    "media": attachment_schema("Tệp ảnh/media tùy chọn đính kèm tin nhắn nhanh cho addQuickMessage / updateQuickMessage."),
                    "filename": { "type": "string", "description": "Tên tệp ảnh dạng phẳng cho changeAccountAvatar, uploadProductPhoto, addQuickMessage, updateQuickMessage." },
                    "content_base64": { "type": "string", "description": "Dữ liệu Base64 dạng phẳng cho tệp ảnh." },
                    "content_text": { "type": "string", "description": "Nội dung văn bản dạng phẳng cho tệp đính kèm." },
                    "keyword": { "type": "string", "description": "Phím tắt từ khóa tin nhắn nhanh (ví dụ \"/gio\") cho addQuickMessage, updateQuickMessage." },
                    "title": { "type": "string", "description": "Nội dung mẫu tin nhắn nhanh cho addQuickMessage, updateQuickMessage." },
                    "item_id": { "type": "integer", "description": "Mã mẫu tin nhắn nhanh cho updateQuickMessage hoặc removeQuickMessage." },
                    "item_ids": {
                        "type": "array",
                        "items": { "type": "integer" },
                        "description": "Danh sách mã mẫu tin nhắn nhanh cần xóa cho removeQuickMessage."
                    },
                    "auto_reply_id": { "type": "integer", "description": "Mã kịch bản trả lời tự động cho updateAutoReply, deleteAutoReply." },
                    "content": { "type": "string", "description": "Nội dung tin nhắn trả lời tự động cho createAutoReply, updateAutoReply." },
                    "is_enable": { "type": "boolean", "description": "Bật/tắt kịch bản trả lời tự động (createAutoReply mặc định true; bắt buộc với updateAutoReply)." },
                    "start_time": { "type": "integer", "description": "Thời gian bắt đầu áp dụng (0 = mọi lúc)." },
                    "end_time": { "type": "integer", "description": "Thời gian kết thúc áp dụng (0 = mọi lúc)." },
                    "scope": {
                        "type": "integer",
                        "enum": [0, 1, 2, 3],
                        "description": "Phạm vi áp dụng AutoReplyScope: 0=Everyone, 1=Stranger, 2=SpecificFriends, 3=FriendsExcept."
                    },
                    "uid": { "type": "string", "description": "Một userId áp dụng cho createAutoReply / updateAutoReply khi scope là 2 hoặc 3." },
                    "uids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Danh sách userId áp dụng cho createAutoReply / updateAutoReply khi scope là 2 (SpecificFriends) hoặc 3 (FriendsExcept)."
                    }
                },
                "required": ["action"],
                "additionalProperties": false
            }),
            timeout_s: 35.0,
            max_result_chars: 24000,
            read_only: false,
            prompt_args: vec![],
            network: ToolNetwork::Internal,
        };
        Self { state, spec }
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolOutput> {
        let _ = check_zalo_operator_caller(&self.state, ctx, None).await?;

        let mut parsed: BusinessProfileArgs = serde_json::from_value(args).map_err(|err| {
            ToolOutput::err(format!("Tham số zalo_business_profile không hợp lệ: {err}"))
        })?;

        let action = parsed.action.trim().to_string();
        if !BUSINESS_PROFILE_ACTIONS.contains(&action.as_str()) {
            return Err(ToolOutput::err(format!(
                "Hành động '{action}' không thuộc danh sách 30 hàm profile_settings / business_autoreply của zalo_business_profile."
            )));
        }

        let account_id = clean_opt_str(parsed.account_id.take());
        let proactive = parsed.proactive.unwrap_or(false);

        let zca_args = if let Some(raw) = parsed.raw_args.take() {
            raw
        } else {
            build_business_profile_args(&action, parsed)?
        };

        Ok(execute_zalo_action(
            &self.state,
            account_id.as_deref(),
            &action,
            zca_args,
            proactive,
        )
        .await)
    }
}

fn validate_dob_format(dob: &str) -> Result<(), ToolOutput> {
    let parts: Vec<&str> = dob.split('-').collect();
    let valid = parts.len() == 3
        && parts[0].len() == 4
        && parts[1].len() == 2
        && parts[2].len() == 2
        && parts.iter().all(|seg| seg.chars().all(|c| c.is_ascii_digit()));
    if !valid {
        return Err(ToolOutput::err(format!(
            "Ngày sinh '{dob}' không hợp lệ — cần định dạng YYYY-MM-DD (ví dụ: 1995-01-01)."
        )));
    }
    Ok(())
}

fn build_product_media_fields(
    payload: &mut Map<String, Value>,
    files: Option<Vec<AttachmentInput>>,
    product_photos: Option<Vec<String>>,
) -> Result<(), ToolOutput> {
    if let Some(raw_files) = files {
        if raw_files.len() > MAX_PRODUCT_MEDIA {
            return Err(ToolOutput::err(format!(
                "Tối đa {MAX_PRODUCT_MEDIA} ảnh trong 'files' cho mỗi sản phẩm."
            )));
        }
        if !raw_files.is_empty() {
            let mut hydrated = Vec::with_capacity(raw_files.len());
            for (idx, file) in raw_files.into_iter().enumerate() {
                hydrated.push(build_attachment_from_input(file, &format!("files[{idx}]"))?);
            }
            payload.insert("files".to_string(), Value::Array(hydrated));
        }
    }

    if let Some(raw_photos) = product_photos {
        let photos: Vec<String> = raw_photos
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if photos.len() > MAX_PRODUCT_MEDIA {
            return Err(ToolOutput::err(format!(
                "Tối đa {MAX_PRODUCT_MEDIA} URL ảnh trong 'product_photos' cho mỗi sản phẩm."
            )));
        }
        if !photos.is_empty() {
            payload.insert("product_photos".to_string(), json!(photos));
        }
    }

    Ok(())
}

fn build_business_profile_args(
    action: &str,
    p: BusinessProfileArgs,
) -> Result<Vec<Value>, ToolOutput> {
    match action {
        // ── profile_settings (12) ────────────────────────────────────────────
        "getOwnId" | "fetchAccountInfo" | "getSettings" => Ok(vec![]),

        "updateSettings" => {
            let setting_type = req_str(p.setting_type, "setting_type")?;
            if !VALID_UPDATE_SETTINGS_TYPES.contains(&setting_type.as_str()) {
                return Err(ToolOutput::err(format!(
                    "setting_type '{setting_type}' không hợp lệ. Giá trị hỗ trợ: {}.",
                    VALID_UPDATE_SETTINGS_TYPES.join(", ")
                )));
            }
            let setting_value = req_i64(p.setting_value, "setting_value")?;
            Ok(vec![json!(setting_type), json!(setting_value)])
        }

        "updateProfile" => {
            let prof = p.profile.unwrap_or_default();
            let name = req_str(prof.name.or(p.name), "profile.name")?;
            let dob = req_str(prof.dob.or(p.dob), "profile.dob")?;
            validate_dob_format(&dob)?;
            let gender = prof
                .gender
                .or(p.gender)
                .ok_or_else(|| ToolOutput::err("Thiếu tham số bắt buộc 'profile.gender' (0=Nam, 1=Nữ)."))?;
            if gender > 1 {
                return Err(ToolOutput::err(format!(
                    "Giá trị 'profile.gender' ({gender}) không hợp lệ — chỉ chấp nhận 0 (Nam) hoặc 1 (Nữ)."
                )));
            }

            let mut payload = Map::new();
            payload.insert(
                "profile".to_string(),
                json!({
                    "name": name,
                    "dob": dob,
                    "gender": gender,
                }),
            );

            if let Some(biz) = p.biz {
                let mut biz_obj = Map::new();
                if let Some(cate) = biz.cate {
                    if cate > 14 {
                        return Err(ToolOutput::err(format!(
                            "Giá trị 'biz.cate' ({cate}) không hợp lệ — BusinessCategory chỉ nằm trong khoảng 0..14."
                        )));
                    }
                    biz_obj.insert("cate".to_string(), json!(cate));
                }
                if let Some(desc) = clean_opt_str(biz.description) {
                    biz_obj.insert("description".to_string(), json!(desc));
                }
                if let Some(addr) = clean_opt_str(biz.address) {
                    biz_obj.insert("address".to_string(), json!(addr));
                }
                if let Some(website) = clean_opt_str(biz.website) {
                    biz_obj.insert("website".to_string(), json!(website));
                }
                if let Some(email) = clean_opt_str(biz.email) {
                    biz_obj.insert("email".to_string(), json!(email));
                }
                if !biz_obj.is_empty() {
                    payload.insert("biz".to_string(), Value::Object(biz_obj));
                }
            }

            Ok(vec![Value::Object(payload)])
        }

        "updateProfileBio" => {
            let status = req_str(p.status, "status")?;
            Ok(vec![json!(status)])
        }

        "updateActiveStatus" => {
            let active = req_bool(p.active, "active")?;
            Ok(vec![json!(active)])
        }

        "updateLang" => {
            if let Some(raw_lang) = clean_opt_str(p.language) {
                let norm = raw_lang.to_ascii_uppercase();
                if norm != "VI" && norm != "EN" {
                    return Err(ToolOutput::err(format!(
                        "Ngôn ngữ '{raw_lang}' không hợp lệ — chỉ hỗ trợ 'VI' hoặc 'EN'."
                    )));
                }
                Ok(vec![json!(norm)])
            } else {
                Ok(vec![])
            }
        }

        "getAvatarList" => match (p.count, p.page) {
            (None, None) => Ok(vec![]),
            (Some(count), None) => Ok(vec![json!(count)]),
            (count_opt, Some(page)) => Ok(vec![json!(count_opt.unwrap_or(50)), json!(page)]),
        },

        "changeAccountAvatar" => {
            let avatar = resolve_required_attachment(
                p.avatar,
                p.filename,
                p.content_base64,
                p.content_text,
                "avatar",
            )?;
            Ok(vec![avatar])
        }

        "deleteAvatar" => {
            let photo_ids = collect_non_empty_strings(p.photo_id, p.photo_ids, "photo_id/photo_ids")?;
            Ok(vec![json!(photo_ids)])
        }

        "reuseAvatar" => {
            let photo_id = req_str(p.photo_id, "photo_id")?;
            Ok(vec![json!(photo_id)])
        }

        // ── business_autoreply (18) ──────────────────────────────────────────
        "getBizAccount" => {
            let friend_id = req_str(p.friend_id, "friend_id")?;
            Ok(vec![json!(friend_id)])
        }

        "getCatalogList" => {
            let mut payload = Map::new();
            if let Some(limit) = p.limit {
                payload.insert("limit".to_string(), json!(limit));
            }
            if let Some(last_id) = parse_opt_i64_value(p.last_product_id, "last_product_id")? {
                payload.insert("lastProductId".to_string(), json!(last_id));
            }
            if let Some(page) = p.page {
                payload.insert("page".to_string(), json!(page));
            }
            if payload.is_empty() {
                Ok(vec![])
            } else {
                Ok(vec![Value::Object(payload)])
            }
        }

        "createCatalog" => {
            let catalog_name = req_str(p.catalog_name.or(p.name), "catalog_name")?;
            Ok(vec![json!(catalog_name)])
        }

        "updateCatalog" => {
            let catalog_id = req_str(p.catalog_id, "catalog_id")?;
            let catalog_name = req_str(p.catalog_name.or(p.name), "catalog_name")?;
            Ok(vec![json!({
                "catalogId": catalog_id,
                "catalogName": catalog_name,
            })])
        }

        "deleteCatalog" => {
            let catalog_id = req_str(p.catalog_id, "catalog_id")?;
            Ok(vec![json!(catalog_id)])
        }

        "getProductCatalogList" => {
            let catalog_id = req_str(p.catalog_id, "catalog_id")?;
            let mut payload = Map::new();
            payload.insert("catalogId".to_string(), json!(catalog_id));
            if let Some(limit) = p.limit {
                payload.insert("limit".to_string(), json!(limit));
            }
            if let Some(version_catalog) = p.version_catalog {
                payload.insert("versionCatalog".to_string(), json!(version_catalog));
            }
            if let Some(last_id) = parse_opt_str_value(p.last_product_id, "last_product_id")? {
                payload.insert("lastProductId".to_string(), json!(last_id));
            }
            if let Some(page) = p.page {
                payload.insert("page".to_string(), json!(page));
            }
            Ok(vec![Value::Object(payload)])
        }

        "createProductCatalog" => {
            let catalog_id = req_str(p.catalog_id, "catalog_id")?;
            let product_name = req_str(p.product_name.or(p.name), "product_name")?;
            let price = req_str_or_num(p.price, "price")?;
            let description = req_str(p.description, "description")?;

            let mut payload = Map::new();
            payload.insert("catalogId".to_string(), json!(catalog_id));
            payload.insert("productName".to_string(), json!(product_name));
            payload.insert("price".to_string(), json!(price));
            payload.insert("description".to_string(), json!(description));
            build_product_media_fields(&mut payload, p.files, p.product_photos)?;
            Ok(vec![Value::Object(payload)])
        }

        "updateProductCatalog" => {
            let catalog_id = req_str(p.catalog_id, "catalog_id")?;
            let product_id = req_str(p.product_id, "product_id")?;
            let product_name = req_str(p.product_name.or(p.name), "product_name")?;
            let price = req_str_or_num(p.price, "price")?;
            let description = req_str(p.description, "description")?;
            let create_time = req_i64(p.create_time, "create_time")?;

            let mut payload = Map::new();
            payload.insert("catalogId".to_string(), json!(catalog_id));
            payload.insert("productId".to_string(), json!(product_id));
            payload.insert("productName".to_string(), json!(product_name));
            payload.insert("price".to_string(), json!(price));
            payload.insert("description".to_string(), json!(description));
            payload.insert("createTime".to_string(), json!(create_time));
            build_product_media_fields(&mut payload, p.files, p.product_photos)?;
            Ok(vec![Value::Object(payload)])
        }

        "deleteProductCatalog" => {
            let catalog_id = req_str(p.catalog_id, "catalog_id")?;
            let product_ids =
                collect_non_empty_strings(p.product_id, p.product_ids, "product_id/product_ids")?;
            Ok(vec![json!({
                "productIds": product_ids,
                "catalogId": catalog_id,
            })])
        }

        "uploadProductPhoto" => {
            let file_val = resolve_required_attachment(
                p.file.or(p.avatar),
                p.filename,
                p.content_base64,
                p.content_text,
                "file",
            )?;
            Ok(vec![json!({ "file": file_val })])
        }

        "getQuickMessageList" => Ok(vec![]),

        "addQuickMessage" => {
            let keyword = req_str(p.keyword, "keyword")?;
            let title = req_str(p.title, "title")?;
            let mut payload = Map::new();
            payload.insert("keyword".to_string(), json!(keyword));
            payload.insert("title".to_string(), json!(title));
            if let Some(media_val) = resolve_optional_attachment(
                p.media,
                p.filename,
                p.content_base64,
                p.content_text,
                "media",
            )? {
                payload.insert("media".to_string(), media_val);
            }
            Ok(vec![Value::Object(payload)])
        }

        "updateQuickMessage" => {
            let keyword = req_str(p.keyword, "keyword")?;
            let title = req_str(p.title, "title")?;
            let item_id = req_i64(p.item_id, "item_id")?;
            let mut payload = Map::new();
            payload.insert("keyword".to_string(), json!(keyword));
            payload.insert("title".to_string(), json!(title));
            if let Some(media_val) = resolve_optional_attachment(
                p.media,
                p.filename,
                p.content_base64,
                p.content_text,
                "media",
            )? {
                payload.insert("media".to_string(), media_val);
            }
            Ok(vec![Value::Object(payload), json!(item_id)])
        }

        "removeQuickMessage" => {
            let item_ids = collect_required_i64s(p.item_id, p.item_ids, "item_id/item_ids")?;
            Ok(vec![json!(item_ids)])
        }

        "getAutoReplyList" => Ok(vec![]),

        "createAutoReply" => {
            let content = req_str(p.content, "content")?;
            let is_enable = p.is_enable.unwrap_or(true);
            let start_time = p.start_time.unwrap_or(0);
            let end_time = p.end_time.unwrap_or(0);
            let scope = p.scope.unwrap_or(0);
            if scope > 3 {
                return Err(ToolOutput::err(format!(
                    "Giá trị 'scope' ({scope}) không hợp lệ — chỉ chấp nhận 0 (Everyone), 1 (Stranger), 2 (SpecificFriends) hoặc 3 (FriendsExcept)."
                )));
            }
            let uids = collect_optional_strings(p.uid, p.uids);
            if (scope == 2 || scope == 3) && uids.is_empty() {
                return Err(ToolOutput::err(
                    "Khi scope là 2 (SpecificFriends) hoặc 3 (FriendsExcept), bắt buộc phải truyền danh sách 'uids'.",
                ));
            }
            let mut payload = Map::new();
            payload.insert("content".to_string(), json!(content));
            payload.insert("isEnable".to_string(), json!(is_enable));
            payload.insert("startTime".to_string(), json!(start_time));
            payload.insert("endTime".to_string(), json!(end_time));
            payload.insert("scope".to_string(), json!(scope));
            if !uids.is_empty() {
                payload.insert("uids".to_string(), json!(uids));
            }
            Ok(vec![Value::Object(payload)])
        }

        "updateAutoReply" => {
            let id = req_i64(p.auto_reply_id, "auto_reply_id")?;
            let content = req_str(p.content, "content")?;
            let is_enable = req_bool(p.is_enable, "is_enable")?;
            let start_time = req_i64(p.start_time, "start_time")?;
            let end_time = req_i64(p.end_time, "end_time")?;
            let scope = p.scope.ok_or_else(|| {
                ToolOutput::err(
                    "Thiếu tham số bắt buộc 'scope' (0=Everyone, 1=Stranger, 2=SpecificFriends, 3=FriendsExcept).",
                )
            })?;
            if scope > 3 {
                return Err(ToolOutput::err(format!(
                    "Giá trị 'scope' ({scope}) không hợp lệ — chỉ chấp nhận 0..3."
                )));
            }
            let uids = collect_optional_strings(p.uid, p.uids);
            if (scope == 2 || scope == 3) && uids.is_empty() {
                return Err(ToolOutput::err(
                    "Khi scope là 2 (SpecificFriends) hoặc 3 (FriendsExcept), bắt buộc phải truyền danh sách 'uids'.",
                ));
            }
            let mut payload = Map::new();
            payload.insert("id".to_string(), json!(id));
            payload.insert("content".to_string(), json!(content));
            payload.insert("isEnable".to_string(), json!(is_enable));
            payload.insert("startTime".to_string(), json!(start_time));
            payload.insert("endTime".to_string(), json!(end_time));
            payload.insert("scope".to_string(), json!(scope));
            if !uids.is_empty() {
                payload.insert("uids".to_string(), json!(uids));
            }
            Ok(vec![Value::Object(payload)])
        }

        "deleteAutoReply" => {
            let id = req_i64(p.auto_reply_id, "auto_reply_id")?;
            Ok(vec![json!(id)])
        }

        _ => Err(ToolOutput::err(format!(
            "Hành động '{action}' không được hỗ trợ bởi zalo_business_profile."
        ))),
    }
}

#[async_trait]
impl ToolHandler for ZaloBusinessProfileTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        match self.execute(args, ctx).await {
            Ok(out) | Err(out) => out,
        }
    }
}

/// Returns the admin Zalo action tools (`zalo_group_admin`, `zalo_business_profile`).
pub fn admin_action_tools(state: Arc<ConnectorsState>) -> Vec<Arc<dyn ToolHandler>> {
    vec![
        Arc::new(ZaloGroupAdminTool::new(state.clone())),
        Arc::new(ZaloBusinessProfileTool::new(state)),
    ]
}
