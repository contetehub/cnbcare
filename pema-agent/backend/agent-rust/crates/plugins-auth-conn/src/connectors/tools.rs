//! Agent tools exposed by the `connectors` plugin for Zalo group discovery, message history,
//! and proactive dispatch:
//! - `zalo_list_groups`: queries connected Zalo personal accounts' groups via `POST /groups`.
//! - `zalo_get_group_messages`: reads recent group chat history from the Zalo connector with
//!   PostgreSQL fallback (`agent_rt.cv_message` & `agent_rt.agent_message`), deduplicated and
//!   filterable by `sender` and `query`.
//! - `zalo_send_group_message`: sends a proactive message/report (with optional attachments) to a
//!   target Zalo group via `POST /send` or `POST /send-attachment`.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use agent_proto::{ToolAudience, ToolContext, ToolHandler, ToolNetwork, ToolOutput, ToolSpecMeta};
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use chrono::{DateTime, SecondsFormat, Utc};
use chrono_tz::Asia::Ho_Chi_Minh;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use tracing::warn;
use uuid::Uuid;

use crate::connectors::channel::ConnectorChannel;
use crate::connectors::plugin::ConnectorsState;
use crate::quick_connect::{
    text_triggers_tag_all, zalo_sent_audit_detail, QuickConnectPolicy, QuickConnectStore,
    QC_CHANNEL_PREFIX,
};
use crate::send_guard::{
    account_label, count_chars, DraftView, NewDraft, Recipient, RecipientKind, SendGuard, SendGuardError,
    SendRequest, SendSource,
};

const ZALO_CONNECTOR: &str = "zalo";
const MAX_ATTACHMENTS: usize = 5;
const MAX_ATTACHMENT_B64_CHARS: usize = 28_000_000;
/// Tên thao tác của nháp / sổ gửi cho `zalo_send_group_message` (dạng A, chạy lại qua `POST /connect/zalo/send`).
pub(crate) const AGENT_GROUP_SEND_ACTION: &str = "zalo.send";

/// Blocks group-originated turns from inspecting or forwarding messages to other Zalo groups
/// (mitigates prompt injection from arbitrary group members).
fn check_caller_allowed(ctx: &ToolContext) -> Result<(), ToolOutput> {
    if ctx.is_group {
        return Err(ToolOutput::err(
            "Không được phép tra cứu hay chuyển tiếp tin nhắn sang nhóm Zalo khác từ bên trong một cuộc trò chuyện nhóm.",
        ));
    }
    Ok(())
}

/// Picks an active channel registered under the `"zalo"` connector (preferring one that is listening).
pub(crate) fn pick_zalo_channel(state: &ConnectorsState) -> Option<Arc<ConnectorChannel>> {
    let channels = state.channels_for_connector(ZALO_CONNECTOR);
    channels
        .iter()
        .find(|ch| ch.listening())
        .cloned()
        .or_else(|| channels.into_iter().next())
}

pub(crate) struct ZaloGroupsFetch {
    pub online: bool,
    pub groups: Vec<Value>,
}

/// Fetches all Zalo groups (`include_disabled: true`) from the active Zalo connector.
pub(crate) async fn fetch_zalo_groups(
    state: &ConnectorsState,
    refresh: bool,
    account_id: Option<&str>,
) -> Result<ZaloGroupsFetch, String> {
    let Some(ch) = pick_zalo_channel(state) else {
        return Ok(ZaloGroupsFetch {
            online: false,
            groups: Vec::new(),
        });
    };
    let payload = json!({
        "refresh": refresh,
        "account_id": account_id,
        "include_disabled": true,
    });
    let resp = ch
        .query_connector("/groups", &payload)
        .await
        .map_err(|err| err.to_string())?;
    let groups = resp
        .get("groups")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(ZaloGroupsFetch {
        online: true,
        groups,
    })
}

/// Hard-filters Zalo groups for a Quick Connect channel: requires `report_enabled == true`
/// AND membership in `all_report_groups || allowed_group_ids`.
pub(crate) fn filter_groups_for_quick_connect(
    groups: &[Value],
    policy: &QuickConnectPolicy,
) -> Vec<Value> {
    groups
        .iter()
        .filter(|g| {
            let report_enabled = g.get("report_enabled").and_then(Value::as_bool) == Some(true);
            let tid_allowed = g
                .get("thread_id")
                .and_then(Value::as_str)
                .is_some_and(|tid| policy.is_group_allowed(tid));
            report_enabled && tid_allowed
        })
        .cloned()
        .collect()
}

/// Resolves the Quick Connect store and live policy when `ctx.channel` is a `qc-<id>` session.
/// Returns `Ok(None)` for non-Quick-Connect channels; returns `Err(ToolOutput)` if the `qc-`
/// channel is missing, paused, revoked, expired, or not allowed to use Zalo.
async fn resolve_qc_zalo_policy(
    state: &ConnectorsState,
    ctx: &ToolContext,
) -> Result<Option<(Arc<QuickConnectStore>, QuickConnectPolicy)>, ToolOutput> {
    let Some(channel_id) = ctx
        .channel
        .as_deref()
        .and_then(|ch| ch.strip_prefix(QC_CHANNEL_PREFIX))
    else {
        return Ok(None);
    };

    let Some(store) = state.quick_connect() else {
        return Err(ToolOutput::err(
            "Quick Connect chưa sẵn sàng — không thể sử dụng công cụ Zalo.",
        ));
    };
    let policy = match store.policy_for_channel(channel_id).await {
        Ok(Some(p)) => p,
        Ok(None) => {
            return Err(ToolOutput::err(
                "Kênh Quick Connect không tồn tại hoặc không hợp lệ.",
            ));
        }
        Err(err) => {
            return Err(ToolOutput::err(format!(
                "Không thể kiểm tra chính sách Quick Connect: {err}"
            )));
        }
    };
    if !policy.can_use_zalo() {
        return Err(ToolOutput::err(
            "Kênh Quick Connect hiện không có quyền sử dụng Zalo (đang tạm dừng, đã thu hồi, hết hạn hoặc chế độ chỉ chat).",
        ));
    }
    Ok(Some((store, policy)))
}

fn find_matching_group<'a>(
    groups: &'a [Value],
    thread_id: &str,
    account_id: Option<&str>,
) -> Option<&'a Value> {
    let mut best: Option<&'a Value> = None;
    for item in groups {
        if item.get("thread_id").and_then(Value::as_str) != Some(thread_id) {
            continue;
        }
        if let Some(req_acc) = account_id {
            if item.get("account_id").and_then(Value::as_str) != Some(req_acc) {
                continue;
            }
        }
        let running = item.get("running").and_then(Value::as_bool) == Some(true);
        if running {
            return Some(item);
        }
        if best.is_none() {
            best = Some(item);
        }
    }
    best
}

#[derive(Debug, Default, Deserialize)]
struct ListGroupsArgs {
    #[serde(default)]
    refresh: Option<bool>,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    include_disabled: Option<bool>,
}

/// `zalo_list_groups` tool handler.
pub struct ZaloListGroupsTool {
    state: Arc<ConnectorsState>,
    spec: ToolSpecMeta,
}

impl ZaloListGroupsTool {
    pub fn new(state: Arc<ConnectorsState>) -> Self {
        let spec = ToolSpecMeta {
            name: "zalo_list_groups".to_string(),
            description: "Liệt kê danh sách các nhóm Zalo của tài khoản Zalo cá nhân đang kết nối (gồm thread_id, tên nhóm, mô tả chủ đề/vai trò description và cờ report_enabled) để chọn nhóm phù hợp nhất trước khi gửi báo cáo hoặc thông báo.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "refresh": {
                        "type": "boolean",
                        "description": "Đồng bộ danh sách nhóm mới nhất từ Zalo (mặc định true)."
                    },
                    "account_id": {
                        "type": "string",
                        "description": "Lọc theo mã tài khoản Zalo cá nhân (tùy chọn)."
                    },
                    "include_disabled": {
                        "type": "boolean",
                        "description": "Bao gồm cả nhóm chưa bật report_enabled (mặc định false khi đã có nhóm bật report_enabled)."
                    }
                },
                "additionalProperties": false
            }),
            timeout_s: 25.0,
            max_result_chars: 16000,
            read_only: true,
            prompt_args: vec![],
            network: ToolNetwork::Internal,
        };
        Self { state, spec }
    }
}

#[async_trait]
impl ToolHandler for ZaloListGroupsTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    fn audience(&self) -> ToolAudience {
        ToolAudience::Internal
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        if let Err(out) = check_caller_allowed(ctx) {
            return out;
        }
        let qc_guard = match resolve_qc_zalo_policy(&self.state, ctx).await {
            Ok(v) => v,
            Err(out) => return out,
        };

        let parsed: ListGroupsArgs = if args.is_null() {
            ListGroupsArgs::default()
        } else {
            match serde_json::from_value(args) {
                Ok(v) => v,
                Err(err) => {
                    return ToolOutput::err(format!("Tham số zalo_list_groups không hợp lệ: {err}"));
                }
            }
        };

        let refresh = parsed.refresh.unwrap_or(true);
        let account_id = parsed
            .account_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let include_disabled = parsed.include_disabled.unwrap_or(false);

        let fetched = match fetch_zalo_groups(&self.state, refresh, account_id).await {
            Ok(f) if f.online => f,
            Ok(_) => {
                return ToolOutput::err(
                    "Chưa có tài khoản Zalo nào đang hoạt động trên connector Zalo.",
                );
            }
            Err(err) => {
                return ToolOutput::err(format!(
                    "Không thể lấy danh sách nhóm từ connector Zalo: {err}"
                ));
            }
        };

        let groups = fetched.groups;
        let (filtered, total_all, whitelist_active, effective_include_disabled) =
            if let Some((_, ref policy)) = qc_guard {
                let allowed = filter_groups_for_quick_connect(&groups, policy);
                let len = allowed.len();
                (allowed, len, true, false)
            } else {
                let any_report_enabled = groups
                    .iter()
                    .any(|g| g.get("report_enabled").and_then(Value::as_bool) == Some(true));
                let list: Vec<Value> = if any_report_enabled && !include_disabled {
                    groups
                        .iter()
                        .filter(|g| g.get("report_enabled").and_then(Value::as_bool) == Some(true))
                        .cloned()
                        .collect()
                } else {
                    groups.clone()
                };
                (list, groups.len(), any_report_enabled, include_disabled)
            };

        let result_json = json!({
            "groups": filtered,
            "total": filtered.len(),
            "total_all": total_all,
            "whitelist_active": whitelist_active,
        });

        match serde_json::to_string_pretty(&result_json) {
            Ok(text) => ToolOutput::ok(text).with_detail(json!({
                "total": filtered.len(),
                "total_all": total_all,
                "whitelist_active": whitelist_active,
                "refresh": refresh,
                "include_disabled": effective_include_disabled,
            })),
            Err(err) => ToolOutput::err(format!("Không thể định dạng kết quả nhóm Zalo: {err}")),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct AttachmentArg {
    pub filename: String,
    #[serde(default)]
    pub content_text: Option<String>,
    #[serde(default)]
    pub content_base64: Option<String>,
    #[serde(default)]
    pub mime_type: Option<String>,
}

pub(crate) struct ZaloSendRequest {
    pub thread_id: String,
    pub text: String,
    pub account_id: Option<String>,
    pub tag_all: bool,
    pub attachments: Vec<AttachmentArg>,
}

pub(crate) struct ZaloSendOutcome {
    pub delivery_id: String,
    pub channel: String,
    pub account_id: String,
    pub thread_id: String,
    pub group_name: String,
    pub tag_all: bool,
    pub sent_parts: Option<Value>,
    pub attachments_sent: Vec<String>,
    pub msg_id: Option<Value>,
}

pub(crate) enum ZaloSendError {
    BadInput(String),
    Forbidden(String),
    NotFound(String),
    Unavailable(String),
    Upstream(String),
}

impl ZaloSendError {
    pub fn into_message(self) -> String {
        match self {
            Self::BadInput(m)
            | Self::Forbidden(m)
            | Self::NotFound(m)
            | Self::Unavailable(m)
            | Self::Upstream(m) => m,
        }
    }
}

// ---------------------------------------------------------------------------
// Phanh cho tin gửi đi của công cụ agent (việc 1, kế hoạch 22/12/2026)
// ---------------------------------------------------------------------------

/// Phanh gửi và chế độ hiện tại cho một lần gửi từ công cụ của agent.
pub(crate) struct AgentSendGuard {
    pub guard: Arc<SendGuard>,
    /// `true`: không gửi, tạo nháp chờ chủ duyệt. `false`: gửi thật qua `reserve`.
    pub requires_approval: bool,
}

/// Lấy phanh gửi và công tắc `agent_requires_approval`. Không có phanh (thiếu plugin `web`)
/// hay đọc cấu hình lỗi thì từ chối: không bao giờ gửi bỏ qua phanh.
pub(crate) async fn agent_send_guard(state: &ConnectorsState) -> Result<AgentSendGuard, ToolOutput> {
    let Some(guard) = state.send_guard() else {
        return Err(ToolOutput::err(
            "Chưa gửi: phanh gửi tin chưa sẵn sàng (plugin web chưa bật) nên công cụ của agent không được gửi tin Zalo.",
        ));
    };
    match guard.config().await {
        Ok(cfg) => Ok(AgentSendGuard {
            guard,
            requires_approval: cfg.agent_requires_approval,
        }),
        Err(err) => Err(ToolOutput::err(format!(
            "Chưa gửi: không đọc được cấu hình phanh gửi tin ({}).",
            err.message
        ))),
    }
}

/// Mã phiên của lượt (rỗng thì bỏ).
pub(crate) fn agent_session_id(ctx: &ToolContext) -> Option<String> {
    let v = ctx.session_id.trim();
    (!v.is_empty()).then(|| v.to_string())
}

/// Tên nguồn ghi vào sổ gửi / nháp: tên khóa Kết nối nhanh nếu lượt chạy trên kênh `qc-*`,
/// không thì tên kênh của lượt (ví dụ `http-ops`).
pub(crate) fn agent_source_name(ctx: &ToolContext, qc_policy: Option<&QuickConnectPolicy>) -> Option<String> {
    if let Some(policy) = qc_policy {
        let name = policy.name.trim();
        if !name.is_empty() {
            return Some(name.to_string());
        }
    }
    ctx.channel
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Lỗi của phanh (429 vượt trần, 422, 500…) thành kết quả lỗi cho model, kèm mã trạng thái.
pub(crate) fn send_guard_error_output(err: SendGuardError) -> ToolOutput {
    let detail = json!({ "ok": false, "sent": false, "status": err.status });
    ToolOutput::err(err.message).with_detail(detail)
}

/// Câu từ chối khi model định gửi kèm tệp lúc đang bật duyệt nháp.
pub(crate) const DRAFT_ATTACHMENTS_UNSUPPORTED: &str = "Chưa gửi và chưa tạo nháp: tin kèm tệp chưa duyệt được qua nháp (nháp chỉ nhận chữ). Hãy báo chủ tự gửi tệp bằng tay, hoặc gửi lại bản chỉ có chữ (không kèm tệp).";

/// Báo chủ mã nháp trong cuộc chat riêng `ops-*` của lượt (kênh và cuộc chat do mã gắn vào
/// `ToolContext`, model không chọn). Kênh khác, thiếu cuộc chat hay gửi lỗi thì `false`.
pub(crate) async fn notify_owner_of_draft(
    state: &ConnectorsState,
    ctx: &ToolContext,
    draft: &DraftView,
) -> bool {
    let (Some(ch), Some(conv)) = (ctx.channel.as_deref(), ctx.conversation_id.as_deref()) else {
        return false;
    };
    state.notify_owner_draft(ch, conv, draft).await
}

/// Kết quả trả model khi đã tạo nháp: rõ là CHƯA GỬI. `told_owner`: hệ thống đã gửi mã nháp
/// cho chủ trong cuộc chat `ops-*`; không thì chủ phải bấm "Gửi" trên bảng điều khiển.
pub(crate) fn draft_created_output(draft: &DraftView, recipients: usize, told_owner: bool) -> ToolOutput {
    let who = match draft.recipient_name.as_deref() {
        Some(name) => format!("{name} (mã {})", draft.recipient_id),
        None => format!("mã {}", draft.recipient_id),
    };
    let kind_vi = match draft.recipient_kind {
        RecipientKind::Group => "nhóm",
        RecipientKind::Person => "người",
        RecipientKind::Unknown => "người nhận",
    };
    let more = if recipients > 1 {
        format!(" (cùng {} người nhận khác trong lần gọi này)", recipients - 1)
    } else {
        String::new()
    };
    let expires = draft
        .expires_at
        .with_timezone(&Ho_Chi_Minh)
        .format("%H:%M ngày %d/%m/%Y")
        .to_string();
    let text = if told_owner {
        format!(
            "CHƯA GỬI. Đã tạo nháp {id} chờ chủ duyệt: {action} tới {kind_vi} {who}{more} qua {acc_label} {acc}; nháp hết hạn lúc {expires} (giờ Việt Nam). \
Hệ thống đã gửi mã nháp cho chủ; không chép lại mã hay nội dung. \
Không được báo là tin đã gửi. Không tạo lại nháp cho cùng nội dung này.",
            id = draft.id,
            action = draft.action,
            acc_label = account_label(&draft.action),
            acc = draft.account_id,
        )
    } else {
        format!(
            "CHƯA GỬI. Đã tạo nháp {id} chờ chủ duyệt: {action} tới {kind_vi} {who}{more} qua {acc_label} {acc}. \
Chủ phải bấm \"Gửi\" trên bảng điều khiển (trang Sổ gửi tin hoặc khối nháp ở trang Chat thử) thì tin mới đi; nháp hết hạn lúc {expires} (giờ Việt Nam). \
Không được báo là tin đã gửi. Không tạo lại nháp cho cùng nội dung này; chỉ cần báo chủ vào duyệt nháp {id}.",
            id = draft.id,
            action = draft.action,
            acc_label = account_label(&draft.action),
            acc = draft.account_id,
        )
    };
    let detail = json!({
        "ok": true,
        "sent": false,
        "status": "drafted",
        "draft_id": draft.id,
        "action": draft.action,
        "account_id": draft.account_id,
        "recipient_id": draft.recipient_id,
        "recipient_kind": draft.recipient_kind,
        "recipient_name": draft.recipient_name,
        "recipients": recipients,
        "expires_at": draft.expires_at.to_rfc3339_opts(SecondsFormat::Secs, true),
        "told_owner": told_owner,
    });
    ToolOutput::ok(text).with_detail(detail)
}

#[derive(Debug, Deserialize)]
struct SendGroupMessageArgs {
    thread_id: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    tag_all: bool,
    #[serde(default)]
    attachments: Option<Vec<AttachmentArg>>,
}

fn validate_filename(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("Tên file đính kèm (filename) không được để trống.".to_string());
    }
    if name.len() > 255 {
        return Err(format!("Tên file đính kèm '{name}' vượt quá 255 ký tự."));
    }
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        return Err(format!(
            "Tên file đính kèm '{name}' không hợp lệ (không được chứa '/', '\\' hoặc '..')."
        ));
    }
    if name.chars().any(char::is_control) {
        return Err(format!(
            "Tên file đính kèm '{name}' không hợp lệ (chứa ký tự điều khiển)."
        ));
    }
    let has_ext = name
        .rsplit_once('.')
        .is_some_and(|(stem, ext)| !stem.is_empty() && !ext.is_empty());
    if !has_ext {
        return Err(format!(
            "Tên file đính kèm '{name}' phải có đuôi mở rộng hợp lệ (ví dụ: bao-cao.csv, bao-cao.pdf)."
        ));
    }
    Ok(name.to_string())
}

fn strip_data_url_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.len() >= 5 && trimmed[..5].eq_ignore_ascii_case("data:") {
        if let Some(comma_idx) = trimmed.find(',') {
            let header = &trimmed[..comma_idx];
            if header.to_ascii_lowercase().ends_with(";base64") {
                return &trimmed[comma_idx + 1..];
            }
        }
    }
    trimmed
}

fn infer_mime_type(filename: &str) -> &'static str {
    let ext = filename
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "csv" => "text/csv",
        "pdf" => "application/pdf",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "html" | "htm" => "text/html",
        "md" => "text/markdown",
        "txt" => "text/plain",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

fn prepare_wire_attachments(
    items: &[AttachmentArg],
) -> Result<(Vec<Value>, Vec<String>), String> {
    if items.len() > MAX_ATTACHMENTS {
        return Err(format!(
            "Chỉ được gửi tối đa {MAX_ATTACHMENTS} file đính kèm trong một lần (nhận {}).",
            items.len()
        ));
    }

    let mut wire = Vec::with_capacity(items.len());
    let mut filenames = Vec::with_capacity(items.len());

    for (idx, item) in items.iter().enumerate() {
        let filename = validate_filename(&item.filename)
            .map_err(|e| format!("File đính kèm #{}: {e}", idx + 1))?;

        let cleaned_b64 = item
            .content_base64
            .as_deref()
            .map(strip_data_url_prefix)
            .map(|s| {
                s.chars()
                    .filter(|c| !c.is_ascii_whitespace())
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty());

        let text_opt = item
            .content_text
            .as_deref()
            .filter(|s| !s.is_empty());

        let data_base64 = if let Some(b64) = cleaned_b64 {
            b64
        } else if let Some(txt) = text_opt {
            if filename.to_ascii_lowercase().ends_with(".csv") && !txt.starts_with('\u{FEFF}') {
                let mut buf = Vec::with_capacity(3 + txt.len());
                buf.extend_from_slice("\u{FEFF}".as_bytes());
                buf.extend_from_slice(txt.as_bytes());
                BASE64_STANDARD.encode(&buf)
            } else {
                BASE64_STANDARD.encode(txt.as_bytes())
            }
        } else {
            return Err(format!(
                "File đính kèm '{}' phải cung cấp 'content_text' hoặc 'content_base64'.",
                filename
            ));
        };

        if data_base64.len() > MAX_ATTACHMENT_B64_CHARS {
            return Err(format!(
                "File đính kèm '{}' vượt quá giới hạn dung lượng cho phép ({MAX_ATTACHMENT_B64_CHARS} ký tự Base64).",
                filename
            ));
        }

        let mime_type = item
            .mime_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| infer_mime_type(&filename).to_string());

        wire.push(json!({
            "filename": filename,
            "data_base64": data_base64,
            "mime_type": mime_type,
        }));
        filenames.push(filename);
    }

    Ok((wire, filenames))
}

/// Checks a group send request (thread id, text or attachments, Quick Connect tag_all/group
/// policy) and encodes its attachments. Returns `(thread_id, wire_attachments, filenames)`.
pub(crate) fn prepare_group_send(
    req: &ZaloSendRequest,
    qc_policy: Option<&QuickConnectPolicy>,
) -> Result<(String, Vec<Value>, Vec<String>), ZaloSendError> {
    let thread_id = req.thread_id.trim().to_string();
    if thread_id.is_empty() {
        return Err(ZaloSendError::BadInput(
            "Thiếu mã thread_id của nhóm Zalo nhận tin.".to_string(),
        ));
    }
    let text = &req.text;
    if text.trim().is_empty() && req.attachments.is_empty() {
        return Err(ZaloSendError::BadInput(
            "Cần cung cấp nội dung tin nhắn (text) hoặc ít nhất một file đính kèm (attachments)."
                .to_string(),
        ));
    }

    if let Some(policy) = qc_policy {
        if !policy.can_use_zalo() {
            return Err(ZaloSendError::Forbidden(
                "Kênh Quick Connect hiện không được phép gửi tin Zalo.".to_string(),
            ));
        }
        if !policy.allow_tag_all && (req.tag_all || text_triggers_tag_all(text)) {
            return Err(ZaloSendError::Forbidden(
                "Kênh Quick Connect này không được phép dùng @All (tag_all).".to_string(),
            ));
        }
        if !policy.is_group_allowed(&thread_id) {
            return Err(ZaloSendError::Forbidden(format!(
                "Kênh Quick Connect không có quyền gửi tin vào nhóm Zalo '{thread_id}'."
            )));
        }
    }

    let (wire_attachments, attachment_filenames) =
        prepare_wire_attachments(&req.attachments).map_err(ZaloSendError::BadInput)?;
    Ok((thread_id, wire_attachments, attachment_filenames))
}

/// Validates request inputs, enforces Quick Connect group/report/tag_all policy when `qc_policy`
/// is provided, and dispatches a proactive message (or attachments) to a Zalo group.
pub(crate) async fn send_zalo_group_message(
    state: &ConnectorsState,
    req: ZaloSendRequest,
    qc_policy: Option<&QuickConnectPolicy>,
) -> Result<ZaloSendOutcome, ZaloSendError> {
    let (thread_id, wire_attachments, attachment_filenames) = prepare_group_send(&req, qc_policy)?;
    let text = req.text.clone();

    let requested_account_id = req
        .account_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let target = resolve_zalo_group_target(state, &thread_id, requested_account_id, qc_policy).await?;
    dispatch_zalo_group_message(
        &target,
        &text,
        req.tag_all,
        &wire_attachments,
        attachment_filenames,
    )
    .await
}

/// A Zalo group resolved for sending: owning running account, display name and target channel.
pub(crate) struct ZaloGroupTarget {
    pub thread_id: String,
    pub account_id: String,
    pub group_name: String,
    pub channel_name: String,
    pub channel: Arc<ConnectorChannel>,
}

impl ZaloGroupTarget {
    /// The group's real name, if the connector knows one (not just the thread id).
    pub fn known_name(&self) -> Option<String> {
        (self.group_name != self.thread_id).then(|| self.group_name.clone())
    }
}

/// Looks up the target group on the Zalo connector (refreshing once if missing), applies the
/// Quick Connect / report-whitelist / running checks and returns the resolved target. Sends nothing.
pub(crate) async fn resolve_zalo_group_target(
    state: &ConnectorsState,
    thread_id: &str,
    requested_account_id: Option<&str>,
    qc_policy: Option<&QuickConnectPolicy>,
) -> Result<ZaloGroupTarget, ZaloSendError> {
    let thread_id = thread_id.trim().to_string();
    let Some(any_zalo_ch) = pick_zalo_channel(state) else {
        return Err(ZaloSendError::Unavailable(
            "Chưa có tài khoản Zalo nào đang hoạt động trên connector Zalo.".to_string(),
        ));
    };

    let mut groups = any_zalo_ch
        .query_connector(
            "/groups",
            &json!({
                "refresh": false,
                "account_id": Value::Null,
                "include_disabled": true,
            }),
        )
        .await
        .map_err(|err| {
            ZaloSendError::Upstream(format!(
                "Không thể tra cứu danh sách nhóm từ connector Zalo: {err}"
            ))
        })?
        .get("groups")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    if find_matching_group(&groups, &thread_id, requested_account_id).is_none() {
        groups = any_zalo_ch
            .query_connector(
                "/groups",
                &json!({
                    "refresh": true,
                    "account_id": Value::Null,
                    "include_disabled": true,
                }),
            )
            .await
            .map_err(|err| {
                ZaloSendError::Upstream(format!(
                    "Không thể đồng bộ danh sách nhóm từ connector Zalo: {err}"
                ))
            })?
            .get("groups")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
    }

    let Some(matched) = find_matching_group(&groups, &thread_id, requested_account_id) else {
        if qc_policy.is_some() {
            return Err(ZaloSendError::Forbidden(format!(
                "Nhóm Zalo '{thread_id}' không tồn tại hoặc không thuộc phạm vi được phép."
            )));
        }
        return Err(match requested_account_id {
            Some(acc) => ZaloSendError::NotFound(format!(
                "Không tìm thấy nhóm Zalo với thread_id '{thread_id}' trên tài khoản Zalo '{acc}' đang chạy."
            )),
            None => ZaloSendError::NotFound(format!(
                "Không tìm thấy nhóm Zalo với thread_id '{thread_id}' trên tài khoản Zalo cá nhân đang chạy."
            )),
        });
    };

    let target_account_id = matched
        .get("account_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if target_account_id.is_empty() {
        return Err(ZaloSendError::Upstream(format!(
            "Không xác định được tài khoản Zalo sở hữu nhóm '{thread_id}'."
        )));
    }

    let group_name = matched
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(thread_id.as_str())
        .to_string();
    let is_running = matched
        .get("running")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let report_enabled = matched
        .get("report_enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if qc_policy.is_some() {
        if !report_enabled {
            return Err(ZaloSendError::Forbidden(format!(
                "Nhóm '{group_name}' ({thread_id}) chưa được bật quyền 'Nhận báo cáo AI' trên Dashboard Zalo."
            )));
        }
        if !is_running {
            return Err(ZaloSendError::Forbidden(format!(
                "Tài khoản Zalo '{target_account_id}' sở hữu nhóm '{group_name}' ({thread_id}) hiện chưa chạy."
            )));
        }
    } else {
        let account_has_whitelist = groups.iter().any(|g| {
            g.get("account_id").and_then(Value::as_str) == Some(target_account_id.as_str())
                && g.get("report_enabled").and_then(Value::as_bool) == Some(true)
        });
        if account_has_whitelist && !report_enabled {
            return Err(ZaloSendError::Forbidden(format!(
                "Nhóm '{group_name}' ({thread_id}) chưa được bật quyền 'Nhận báo cáo AI' trên Dashboard Zalo."
            )));
        }
        if !is_running {
            return Err(ZaloSendError::Unavailable(format!(
                "Tài khoản Zalo '{target_account_id}' sở hữu nhóm '{group_name}' ({thread_id}) hiện chưa chạy."
            )));
        }
    }

    let target_channel_name = format!("zalo-{target_account_id}");
    let Some(target_ch) = state.channel_by_name(&target_channel_name) else {
        return Err(ZaloSendError::Unavailable(format!(
            "Kênh '{target_channel_name}' chưa được đăng ký hoặc chưa chạy trên connector Zalo."
        )));
    };

    Ok(ZaloGroupTarget {
        thread_id,
        account_id: target_account_id,
        group_name,
        channel_name: target_channel_name,
        channel: target_ch,
    })
}

/// Dispatches a proactive message (or attachments) to an already-resolved Zalo group.
pub(crate) async fn dispatch_zalo_group_message(
    target: &ZaloGroupTarget,
    text: &str,
    tag_all: bool,
    wire_attachments: &[Value],
    attachment_filenames: Vec<String>,
) -> Result<ZaloSendOutcome, ZaloSendError> {
    let thread_id = target.thread_id.clone();
    let group_name = target.group_name.clone();
    let target_ch = &target.channel;
    let delivery_id = format!("zalo-grp-{}", Uuid::new_v4());
    let mut metadata = BTreeMap::new();
    metadata.insert("thread_type".to_string(), "group".to_string());
    metadata.insert("proactive".to_string(), "1".to_string());
    if tag_all {
        metadata.insert("tag_all".to_string(), "1".to_string());
    }

    let resp = if wire_attachments.is_empty() {
        target_ch
            .send_proactive_message(&delivery_id, &thread_id, text, metadata)
            .await
            .map_err(|err| {
                ZaloSendError::Upstream(format!(
                    "Gửi tin nhắn vào nhóm Zalo '{group_name}' ({thread_id}) thất bại: {err}"
                ))
            })?
    } else {
        target_ch
            .send_proactive_attachments(
                &delivery_id,
                &thread_id,
                text,
                wire_attachments,
                metadata,
            )
            .await
            .map_err(|err| {
                ZaloSendError::Upstream(format!(
                    "Gửi tin nhắn kèm file vào nhóm Zalo '{group_name}' ({thread_id}) thất bại: {err}"
                ))
            })?
    };

    Ok(ZaloSendOutcome {
        delivery_id,
        channel: target.channel_name.clone(),
        account_id: target.account_id.clone(),
        thread_id,
        group_name,
        tag_all,
        sent_parts: resp.get("sent").cloned(),
        attachments_sent: attachment_filenames,
        msg_id: resp.get("msg_id").cloned(),
    })
}

/// `zalo_send_group_message` tool handler.
pub struct ZaloSendGroupMessageTool {
    state: Arc<ConnectorsState>,
    spec: ToolSpecMeta,
}

impl ZaloSendGroupMessageTool {
    pub fn new(state: Arc<ConnectorsState>) -> Self {
        let spec = ToolSpecMeta {
            name: "zalo_send_group_message".to_string(),
            description: "Gửi báo cáo, tin nhắn thông báo hoặc file báo cáo đính kèm (.csv chuẩn Excel UTF-8 BOM, .md, .html, .pdf, .xlsx, ảnh...) vào một nhóm Zalo cụ thể (theo thread_id lấy từ zalo_list_groups) thông qua tài khoản Zalo cá nhân. Khi chủ bật duyệt, lệnh gửi chỉ thành nháp chờ chủ duyệt, chưa gửi.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "thread_id": {
                        "type": "string",
                        "description": "Mã thread_id của nhóm Zalo nhận tin (bắt buộc lấy từ zalo_list_groups)."
                    },
                    "text": {
                        "type": "string",
                        "description": "Nội dung báo cáo hoặc tin nhắn cần gửi vào nhóm Zalo (có thể bỏ trống nếu có attachments; bắt buộc có ít nhất text hoặc attachments)."
                    },
                    "account_id": {
                        "type": "string",
                        "description": "Mã tài khoản Zalo cá nhân dùng để gửi (tùy chọn; tự động chọn tài khoản đang chạy sở hữu nhóm này nếu bỏ trống)."
                    },
                    "tag_all": {
                        "type": "boolean",
                        "description": "Đặt true khi người dùng yêu cầu tag all (@All) toàn bộ thành viên trong nhóm Zalo."
                    },
                    "attachments": {
                        "type": "array",
                        "maxItems": MAX_ATTACHMENTS,
                        "description": "Danh sách file đính kèm (tối đa 5 file/lần). Với file văn bản (.csv, .md, .html, .txt, .json) truyền content_text (file .csv tự động chèn UTF-8 BOM để mở Excel tiếng Việt chuẩn); với file nhị phân (.pdf, .xlsx, .docx, .png, .jpg, .webp) truyền content_base64.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "filename": {
                                    "type": "string",
                                    "description": "Tên file có đuôi mở rộng (ví dụ: bao-cao-doanh-thu.csv, bao-cao.html, bao-cao.md, bieu-do.png, bao-cao.pdf, bang-ke.xlsx). Không chứa '/', '\\', '..' hay ký tự điều khiển."
                                },
                                "content_text": {
                                    "type": "string",
                                    "description": "Nội dung văn bản thuần do AI tự sinh (cho .csv, .md, .html, .txt, .json). File .csv tự động ghép UTF-8 BOM trước khi mã hóa Base64."
                                },
                                "content_base64": {
                                    "type": "string",
                                    "description": "Dữ liệu nhị phân dạng Base64 chuẩn (cho .pdf, .xlsx, .docx, .png, .jpg, .webp; tự động cắt tiền tố data:...;base64, nếu có)."
                                },
                                "mime_type": {
                                    "type": "string",
                                    "description": "Loại MIME tùy chọn (tự suy từ đuôi file nếu bỏ trống)."
                                }
                            },
                            "required": ["filename"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["thread_id"],
                "additionalProperties": false
            }),
            timeout_s: 90.0,
            max_result_chars: 4000,
            read_only: false,
            prompt_args: vec!["text".to_string()],
            network: ToolNetwork::Internal,
        };
        Self { state, spec }
    }
}

#[async_trait]
impl ToolHandler for ZaloSendGroupMessageTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    fn audience(&self) -> ToolAudience {
        ToolAudience::Internal
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        if let Err(out) = check_caller_allowed(ctx) {
            return out;
        }
        let qc_guard = match resolve_qc_zalo_policy(&self.state, ctx).await {
            Ok(v) => v,
            Err(out) => return out,
        };

        let parsed: SendGroupMessageArgs = match serde_json::from_value(args) {
            Ok(v) => v,
            Err(err) => {
                return ToolOutput::err(format!(
                    "Tham số zalo_send_group_message không hợp lệ: {err}"
                ));
            }
        };

        let thread_id = parsed.thread_id.trim().to_string();
        let text = parsed.text.unwrap_or_default();
        let raw_attachments = parsed.attachments.unwrap_or_default();

        // Existing Quick Connect checks run before the send guard, so a draft never holds a
        // send the key could not make.
        if let Some((ref store, ref policy)) = qc_guard {
            if !policy.allow_tag_all && (parsed.tag_all || text_triggers_tag_all(&text)) {
                store
                    .record_event(
                        "zalo_send_denied",
                        Some(&policy.channel_id),
                        None,
                        Some(&policy.name),
                        None,
                        Some(&format!("tool denied tag_all thread_id={thread_id}")),
                    )
                    .await;
                return ToolOutput::err(
                    "Kênh Quick Connect này không được phép dùng @All (tag_all).",
                );
            }
            if !thread_id.is_empty() && !policy.is_group_allowed(&thread_id) {
                store
                    .record_event(
                        "zalo_send_denied",
                        Some(&policy.channel_id),
                        None,
                        Some(&policy.name),
                        None,
                        Some(&format!("tool denied group thread_id={thread_id}")),
                    )
                    .await;
                return ToolOutput::err(format!(
                    "Kênh Quick Connect không có quyền gửi tin vào nhóm Zalo '{thread_id}'."
                ));
            }
        }

        // Send guard: no guard → refuse, never send around it.
        let sg = match agent_send_guard(&self.state).await {
            Ok(v) => v,
            Err(out) => return out,
        };
        let policy_ref = qc_guard.as_ref().map(|(_, p)| p);
        let source_name = agent_source_name(ctx, policy_ref);

        let send_req = ZaloSendRequest {
            thread_id: thread_id.clone(),
            text,
            account_id: parsed.account_id,
            tag_all: parsed.tag_all,
            attachments: raw_attachments,
        };

        // Records a Quick Connect denial for a Forbidden error, then turns the error into a tool error.
        let deny = |err: ZaloSendError| {
            let qc = qc_guard.as_ref();
            async move {
                if let (Some((store, policy)), ZaloSendError::Forbidden(ref reason)) = (qc, &err) {
                    store
                        .record_event(
                            "zalo_send_denied",
                            Some(&policy.channel_id),
                            None,
                            Some(&policy.name),
                            None,
                            Some(reason),
                        )
                        .await;
                }
                ToolOutput::err(err.into_message())
            }
        };

        if sg.requires_approval {
            // Draft mode: files cannot be drafted yet (drafts hold at most 32 KB of args).
            if !send_req.attachments.is_empty() {
                return ToolOutput::err(DRAFT_ATTACHMENTS_UNSUPPORTED);
            }
            if let Err(err) = prepare_group_send(&send_req, policy_ref) {
                return deny(err).await;
            }
            let requested_account = send_req
                .account_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let target = match resolve_zalo_group_target(
                &self.state,
                &thread_id,
                requested_account,
                policy_ref,
            )
            .await
            {
                Ok(t) => t,
                Err(err) => return deny(err).await,
            };
            // Shape A: exactly the body fields of `POST /connect/zalo/send`, without attachments.
            let draft_args = json!({
                "thread_id": target.thread_id,
                "text": send_req.text,
                "account_id": target.account_id,
                "tag_all": send_req.tag_all,
            });
            let draft = NewDraft {
                session_id: agent_session_id(ctx),
                source_name,
                account_id: target.account_id.clone(),
                action: AGENT_GROUP_SEND_ACTION.to_string(),
                args: draft_args,
                recipient: Recipient::new(
                    target.thread_id.clone(),
                    RecipientKind::Group,
                    target.known_name(),
                ),
                text: Some(send_req.text.clone()),
                text_chars: None,
                attachments: 0,
            };
            return match sg.guard.create_draft(draft).await {
                Ok(view) => {
                    let told_owner = notify_owner_of_draft(&self.state, ctx, &view).await;
                    draft_created_output(&view, 1, told_owner)
                }
                Err(err) => send_guard_error_output(err),
            };
        }

        // Direct mode: Quick Connect key quota (qc-* turns), then the per-recipient guard.
        let quota_permit = if let Some((ref store, ref policy)) = qc_guard {
            match store.reserve_send_quota(&policy.channel_id).await {
                Ok(permit) => Some(permit),
                Err(err) => {
                    store
                        .record_event(
                            "zalo_send_denied",
                            Some(&policy.channel_id),
                            None,
                            Some(&policy.name),
                            None,
                            Some(&err.message),
                        )
                        .await;
                    return ToolOutput::err(err.message);
                }
            }
        } else {
            None
        };

        let (thread_id, wire_attachments, attachment_filenames) =
            match prepare_group_send(&send_req, policy_ref) {
                Ok(v) => v,
                Err(err) => return deny(err).await,
            };
        let requested_account = send_req
            .account_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let target =
            match resolve_zalo_group_target(&self.state, &thread_id, requested_account, policy_ref)
                .await
            {
                Ok(t) => t,
                Err(err) => return deny(err).await,
            };
        let permit = match sg
            .guard
            .reserve(SendRequest {
                source: SendSource::Agent,
                source_name,
                account_id: target.account_id.clone(),
                action: AGENT_GROUP_SEND_ACTION.to_string(),
                recipient: Recipient::new(
                    target.thread_id.clone(),
                    RecipientKind::Group,
                    target.known_name(),
                ),
                text_chars: count_chars(&send_req.text),
            })
            .await
        {
            Ok(p) => p,
            Err(err) => return send_guard_error_output(err),
        };

        let outcome = match dispatch_zalo_group_message(
            &target,
            &send_req.text,
            send_req.tag_all,
            &wire_attachments,
            attachment_filenames,
        )
        .await
        {
            Ok(out) => {
                permit.sent().await;
                out
            }
            Err(err) => {
                let reason = match &err {
                    ZaloSendError::BadInput(_) => "bad_input",
                    ZaloSendError::Forbidden(_) => "forbidden",
                    ZaloSendError::NotFound(_) => "not_found",
                    ZaloSendError::Unavailable(_) => "unavailable",
                    ZaloSendError::Upstream(_) => "upstream",
                };
                permit.failed(reason).await;
                return deny(err).await;
            }
        };

        if let (Some(permit), Some((store, policy))) = (quota_permit, &qc_guard) {
            let _ = permit.commit(None).await;
            let detail = zalo_sent_audit_detail(&outcome.thread_id, &outcome.delivery_id);
            store
                .record_event(
                    "zalo_sent",
                    Some(&policy.channel_id),
                    None,
                    Some(&policy.name),
                    None,
                    Some(&detail),
                )
                .await;
        }

        let result_json = json!({
            "ok": true,
            "sent": true,
            "delivery_id": outcome.delivery_id,
            "channel": outcome.channel,
            "account_id": outcome.account_id,
            "thread_id": outcome.thread_id,
            "group_name": outcome.group_name,
            "tag_all": outcome.tag_all,
            "sent_parts": outcome.sent_parts,
            "attachments_sent": outcome.attachments_sent,
            "msg_id": outcome.msg_id,
        });

        match serde_json::to_string_pretty(&result_json) {
            Ok(text) => ToolOutput::ok(text).with_detail(result_json),
            Err(err) => ToolOutput::err(format!("Đã gửi tin nhưng không thể định dạng phản hồi: {err}")),
        }
    }
}

/// Normalizes Vietnamese text to lowercase ASCII without diacritics (including `đ`/`Đ` -> `d`
/// and stripping Unicode combining diacritical marks `\u{0300}..=\u{036F}`) and trims whitespace.
fn fold_vi(input: &str) -> String {
    let trimmed = input.trim();
    let mut out = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        if ('\u{0300}'..='\u{036F}').contains(&ch) {
            continue;
        }
        let mapped = match ch {
            'à' | 'á' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ằ' | 'ắ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ầ' | 'ấ'
            | 'ẩ' | 'ẫ' | 'ậ' | 'À' | 'Á' | 'Ả' | 'Ã' | 'Ạ' | 'Ă' | 'Ằ' | 'Ắ' | 'Ẳ' | 'Ẵ' | 'Ặ'
            | 'Â' | 'Ầ' | 'Ấ' | 'Ẩ' | 'Ẫ' | 'Ậ' => Some('a'),
            'è' | 'é' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ề' | 'ế' | 'ể' | 'ễ' | 'ệ' | 'È' | 'É' | 'Ẻ'
            | 'Ẽ' | 'Ẹ' | 'Ê' | 'Ề' | 'Ế' | 'Ể' | 'Ễ' | 'Ệ' => Some('e'),
            'ì' | 'í' | 'ỉ' | 'ĩ' | 'ị' | 'Ì' | 'Í' | 'Ỉ' | 'Ĩ' | 'Ị' => Some('i'),
            'ò' | 'ó' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ồ' | 'ố' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ờ' | 'ớ'
            | 'ở' | 'ỡ' | 'ợ' | 'Ò' | 'Ó' | 'Ỏ' | 'Õ' | 'Ọ' | 'Ô' | 'Ồ' | 'Ố' | 'Ổ' | 'Ỗ' | 'Ộ'
            | 'Ơ' | 'Ờ' | 'Ớ' | 'Ở' | 'Ỡ' | 'Ợ' => Some('o'),
            'ù' | 'ú' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ừ' | 'ứ' | 'ử' | 'ữ' | 'ự' | 'Ù' | 'Ú' | 'Ủ'
            | 'Ũ' | 'Ụ' | 'Ư' | 'Ừ' | 'Ứ' | 'Ử' | 'Ữ' | 'Ự' => Some('u'),
            'ỳ' | 'ý' | 'ỷ' | 'ỹ' | 'ỵ' | 'Ỳ' | 'Ý' | 'Ỷ' | 'Ỹ' | 'Ỵ' => Some('y'),
            'đ' | 'Đ' => Some('d'),
            _ => None,
        };
        if let Some(ascii) = mapped {
            out.push(ascii);
        } else {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
        }
    }
    out
}

fn value_to_string_id(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn value_to_ts_ms(item: &Value) -> i64 {
    let raw = item
        .get("ts_ms")
        .or_else(|| item.get("ts"))
        .or_else(|| item.get("timestamp"));
    let parsed = match raw {
        Some(Value::Number(n)) => n.as_i64(),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    };
    if let Some(ts) = parsed {
        if ts > 0 && ts < 10_000_000_000 {
            return ts * 1000;
        }
        return ts;
    }
    if let Some(at_str) = item.get("at").and_then(Value::as_str) {
        if let Ok(dt) = DateTime::parse_from_rfc3339(at_str.trim()) {
            return dt.timestamp_millis();
        }
    }
    0
}

fn format_ts_ms_iso(ts_ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ts_ms)
        .map(|dt| {
            dt.with_timezone(&Ho_Chi_Minh)
                .to_rfc3339_opts(SecondsFormat::Secs, false)
        })
        .unwrap_or_default()
}

#[derive(Debug, Clone)]
struct GroupMsgRecord {
    msg_id: String,
    sender_id: String,
    sender_name: String,
    origin: String,
    ts_ms: i64,
    text: String,
    sender_folded: String,
    text_folded: String,
    from_connector: bool,
}

impl GroupMsgRecord {
    fn new(
        msg_id: String,
        sender_id: String,
        sender_name: String,
        origin: String,
        ts_ms: i64,
        text: String,
        from_connector: bool,
    ) -> Self {
        let sender_folded = fold_vi(&sender_name);
        let text_folded = fold_vi(&text);
        Self {
            msg_id,
            sender_id,
            sender_name,
            origin,
            ts_ms,
            text,
            sender_folded,
            text_folded,
            from_connector,
        }
    }
}

/// Validates group access under Zero-Trust rules (mirroring `send_zalo_group_message`), fetches
/// recent Zalo group messages from the connector `/group-messages` endpoint and supplements/falls
/// back to PostgreSQL (`agent_rt.cv_message` and `agent_rt.agent_message`), deduplicates, sorts
/// chronologically, and filters by optional `sender` and `query`.
pub(crate) async fn read_zalo_group_messages(
    state: &ConnectorsState,
    thread_id: &str,
    account_id: Option<&str>,
    limit: usize,
    sender: Option<&str>,
    query: Option<&str>,
    qc_policy: Option<&QuickConnectPolicy>,
) -> Result<Value, ZaloSendError> {
    let thread_id = thread_id.trim().to_string();
    if thread_id.is_empty() {
        return Err(ZaloSendError::BadInput(
            "Thiếu mã thread_id của nhóm Zalo cần đọc tin nhắn.".to_string(),
        ));
    }
    let limit = limit.clamp(1, 200);

    if let Some(policy) = qc_policy {
        if !policy.can_use_zalo() {
            return Err(ZaloSendError::Forbidden(
                "Kênh Quick Connect hiện không được phép truy cập Zalo.".to_string(),
            ));
        }
        if !policy.is_group_allowed(&thread_id) {
            return Err(ZaloSendError::Forbidden(format!(
                "Kênh Quick Connect không có quyền đọc tin nhắn nhóm Zalo '{thread_id}'."
            )));
        }
    }

    let requested_account_id = account_id.map(str::trim).filter(|s| !s.is_empty());

    let Some(any_zalo_ch) = pick_zalo_channel(state) else {
        return Err(ZaloSendError::Unavailable(
            "Chưa có tài khoản Zalo nào đang hoạt động trên connector Zalo.".to_string(),
        ));
    };

    let mut groups = any_zalo_ch
        .query_connector(
            "/groups",
            &json!({
                "refresh": false,
                "account_id": Value::Null,
                "include_disabled": true,
            }),
        )
        .await
        .map_err(|err| {
            ZaloSendError::Upstream(format!(
                "Không thể tra cứu danh sách nhóm từ connector Zalo: {err}"
            ))
        })?
        .get("groups")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    if find_matching_group(&groups, &thread_id, requested_account_id).is_none() {
        groups = any_zalo_ch
            .query_connector(
                "/groups",
                &json!({
                    "refresh": true,
                    "account_id": Value::Null,
                    "include_disabled": true,
                }),
            )
            .await
            .map_err(|err| {
                ZaloSendError::Upstream(format!(
                    "Không thể đồng bộ danh sách nhóm từ connector Zalo: {err}"
                ))
            })?
            .get("groups")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
    }

    let Some(matched) = find_matching_group(&groups, &thread_id, requested_account_id) else {
        if qc_policy.is_some() {
            return Err(ZaloSendError::Forbidden(format!(
                "Nhóm Zalo '{thread_id}' không tồn tại hoặc không thuộc phạm vi được phép."
            )));
        }
        return Err(match requested_account_id {
            Some(acc) => ZaloSendError::NotFound(format!(
                "Không tìm thấy nhóm Zalo với thread_id '{thread_id}' trên tài khoản Zalo '{acc}' đang chạy."
            )),
            None => ZaloSendError::NotFound(format!(
                "Không tìm thấy nhóm Zalo với thread_id '{thread_id}' trên tài khoản Zalo cá nhân đang chạy."
            )),
        });
    };

    let target_account_id = matched
        .get("account_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if target_account_id.is_empty() {
        return Err(ZaloSendError::Upstream(format!(
            "Không xác định được tài khoản Zalo sở hữu nhóm '{thread_id}'."
        )));
    }

    let group_name = matched
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(thread_id.as_str())
        .to_string();
    let report_enabled = matched
        .get("report_enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if qc_policy.is_some() {
        if !report_enabled {
            return Err(ZaloSendError::Forbidden(format!(
                "Nhóm '{group_name}' ({thread_id}) chưa được bật quyền 'Nhận báo cáo AI' trên Dashboard Zalo."
            )));
        }
    } else {
        let account_has_whitelist = groups.iter().any(|g| {
            g.get("account_id").and_then(Value::as_str) == Some(target_account_id.as_str())
                && g.get("report_enabled").and_then(Value::as_bool) == Some(true)
        });
        if account_has_whitelist && !report_enabled {
            return Err(ZaloSendError::Forbidden(format!(
                "Nhóm '{group_name}' ({thread_id}) chưa được bật quyền 'Nhận báo cáo AI' trên Dashboard Zalo."
            )));
        }
    }

    let target_channel_name = format!("zalo-{target_account_id}");

    // Step 3: Query Zalo connector `/group-messages` (non-fatal on upstream error so PostgreSQL fallback runs).
    let mut connector_err: Option<String> = None;
    let mut connector_msgs: Vec<GroupMsgRecord> = Vec::new();
    match any_zalo_ch
        .query_connector(
            "/group-messages",
            &json!({
                "thread_id": thread_id,
                "account_id": target_account_id,
                "limit": 200,
            }),
        )
        .await
    {
        Ok(resp) => {
            if let Some(items) = resp.get("messages").and_then(Value::as_array) {
                for item in items {
                    let text = item
                        .get("text")
                        .or_else(|| item.get("content"))
                        .or_else(|| item.get("body"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                    if text.is_empty() {
                        continue;
                    }
                    let msg_id = value_to_string_id(
                        item.get("msg_id")
                            .or_else(|| item.get("id"))
                            .or_else(|| item.get("external_id")),
                    );
                    let sender_id = value_to_string_id(
                        item.get("sender_id")
                            .or_else(|| item.get("uid_from"))
                            .or_else(|| item.get("from_id")),
                    );
                    let sender_name = item
                        .get("sender_name")
                        .or_else(|| item.get("d_name"))
                        .or_else(|| item.get("sender"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                    let origin = item
                        .get("origin")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| {
                            if item.get("is_self").and_then(Value::as_bool) == Some(true) {
                                "own".to_string()
                            } else {
                                "inbound".to_string()
                            }
                        });
                    let ts_ms = value_to_ts_ms(item);
                    connector_msgs.push(GroupMsgRecord::new(
                        msg_id,
                        sender_id,
                        sender_name,
                        origin,
                        ts_ms,
                        text,
                        true,
                    ));
                }
            }
        }
        Err(err) => {
            warn!(
                thread_id = %thread_id,
                account_id = %target_account_id,
                error = %err,
                "zalo connector /group-messages failed; falling back to PostgreSQL history"
            );
            connector_err = Some(err.to_string());
        }
    }

    // Step 4: Supplemental / fallback history from PostgreSQL (`cv_message` and `agent_message`).
    let mut pg_cv_msgs: Vec<GroupMsgRecord> = Vec::new();
    match sqlx::query(
        "SELECT m.external_id, m.sender_id, m.sender_name, m.origin, \
                (EXTRACT(EPOCH FROM m.at) * 1000)::bigint AS ts_ms, m.text \
         FROM agent_rt.cv_message m \
         JOIN agent_rt.cv_conversation c \
           ON c.tenant_id = m.tenant_id \
          AND c.agent = m.agent \
          AND c.id = m.conversation_id \
         WHERE m.tenant_id = $1 \
           AND m.agent = $2 \
           AND c.channel = $3 \
           AND c.external_id = $4 \
         ORDER BY m.at DESC \
         LIMIT 200",
    )
    .bind(&state.ctx().tenant_id)
    .bind(&state.ctx().agent_name)
    .bind(&target_channel_name)
    .bind(&thread_id)
    .fetch_all(&state.ctx().db)
    .await
    {
        Ok(rows) => {
            for row in rows {
                let text: String = row.try_get("text").unwrap_or_default();
                let text_trimmed = text.trim();
                if text_trimmed.is_empty() {
                    continue;
                }
                let msg_id: String = row.try_get("external_id").unwrap_or_default();
                let sender_id: String = row.try_get("sender_id").unwrap_or_default();
                let sender_name: String = row.try_get("sender_name").unwrap_or_default();
                let origin: String = row.try_get("origin").unwrap_or_default();
                let ts_ms: i64 = row.try_get("ts_ms").unwrap_or(0);
                pg_cv_msgs.push(GroupMsgRecord::new(
                    msg_id.trim().to_string(),
                    sender_id.trim().to_string(),
                    sender_name.trim().to_string(),
                    origin.trim().to_string(),
                    ts_ms,
                    text_trimmed.to_string(),
                    false,
                ));
            }
        }
        Err(err) => {
            warn!(
                thread_id = %thread_id,
                channel = %target_channel_name,
                error = %err,
                "failed to query agent_rt.cv_message for Zalo group history"
            );
        }
    }

    let mut pg_agent_msgs: Vec<GroupMsgRecord> = Vec::new();
    let session_pattern = format!("{}:{}:{}:%", state.ctx().agent_name, target_channel_name, thread_id);
    match sqlx::query(
        "SELECT message, (EXTRACT(EPOCH FROM created_at) * 1000)::bigint AS ts_ms \
         FROM agent_rt.agent_message \
         WHERE tenant_id = $1 \
           AND session_id LIKE $2 \
         ORDER BY created_at DESC \
         LIMIT 200",
    )
    .bind(&state.ctx().tenant_id)
    .bind(&session_pattern)
    .fetch_all(&state.ctx().db)
    .await
    {
        Ok(rows) => {
            for row in rows {
                let message: Value = row.try_get("message").unwrap_or(Value::Null);
                if message.get("role").and_then(Value::as_str) != Some("user") {
                    continue;
                }
                let raw_text = message
                    .get("blocks")
                    .and_then(Value::as_array)
                    .and_then(|blocks| blocks.first())
                    .and_then(|block| block.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim();
                if raw_text.is_empty() || raw_text.starts_with("[System]") {
                    continue;
                }
                let (sender_name, body_text) = match raw_text.split_once(": ") {
                    Some((prefix, rest))
                        if !prefix.trim().is_empty()
                            && !prefix.contains('\n')
                            && !rest.trim().is_empty() =>
                    {
                        (prefix.trim().to_string(), rest.trim().to_string())
                    }
                    _ => (String::new(), raw_text.to_string()),
                };
                let ts_ms: i64 = row.try_get("ts_ms").unwrap_or(0);
                pg_agent_msgs.push(GroupMsgRecord::new(
                    String::new(),
                    String::new(),
                    sender_name,
                    "inbound".to_string(),
                    ts_ms,
                    body_text,
                    false,
                ));
            }
        }
        Err(err) => {
            warn!(
                thread_id = %thread_id,
                session_pattern = %session_pattern,
                error = %err,
                "failed to query agent_rt.agent_message for Zalo group history"
            );
        }
    }

    if connector_msgs.is_empty() && pg_cv_msgs.is_empty() && pg_agent_msgs.is_empty() {
        if let Some(err_msg) = connector_err {
            return Err(ZaloSendError::Upstream(format!(
                "Không thể đọc lịch sử tin nhắn nhóm Zalo '{group_name}' ({thread_id}): {err_msg}"
            )));
        }
    }

    // Step 5: Merge & deduplicate (connector > cv_message > agent_message), sort ascending by ts_ms.
    let mut merged: Vec<GroupMsgRecord> = Vec::new();
    let mut seen_msg_ids: HashSet<String> = HashSet::new();

    for cand in connector_msgs
        .into_iter()
        .chain(pg_cv_msgs.into_iter())
        .chain(pg_agent_msgs.into_iter())
    {
        if !cand.msg_id.is_empty() && seen_msg_ids.contains(&cand.msg_id) {
            continue;
        }
        let is_fuzzy_dup = merged.iter().any(|existing| {
            let cross_source_or_unkeyed = existing.from_connector != cand.from_connector
                || existing.msg_id.is_empty()
                || cand.msg_id.is_empty();
            cross_source_or_unkeyed
                && existing.sender_folded == cand.sender_folded
                && existing.text_folded == cand.text_folded
                && existing.ts_ms.abs_diff(cand.ts_ms) < 120_000
        });
        if is_fuzzy_dup {
            continue;
        }
        if !cand.msg_id.is_empty() {
            seen_msg_ids.insert(cand.msg_id.clone());
        }
        merged.push(cand);
    }

    merged.sort_by_key(|m| m.ts_ms);

    // Step 6: Apply optional `sender` and `query` filters, then keep last `limit` messages.
    let sender_raw = sender.map(str::trim).filter(|s| !s.is_empty());
    let sender_folded = sender_raw.map(fold_vi).filter(|s| !s.is_empty());
    let query_folded = query
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(fold_vi)
        .filter(|s| !s.is_empty());

    let mut filtered: Vec<GroupMsgRecord> = merged
        .into_iter()
        .filter(|m| {
            if let Some(s_raw) = sender_raw {
                let name_matches = sender_folded
                    .as_deref()
                    .is_some_and(|sf| !sf.is_empty() && m.sender_folded.contains(sf));
                let id_matches = !m.sender_id.is_empty() && m.sender_id == s_raw;
                if !name_matches && !id_matches {
                    return false;
                }
            }
            if let Some(ref qf) = query_folded {
                if !m.text_folded.contains(qf.as_str()) {
                    return false;
                }
            }
            true
        })
        .collect();

    if filtered.len() > limit {
        let drop_count = filtered.len() - limit;
        filtered.drain(0..drop_count);
    }

    let final_msgs: Vec<Value> = filtered
        .into_iter()
        .map(|m| {
            json!({
                "msg_id": m.msg_id,
                "sender_id": m.sender_id,
                "sender_name": m.sender_name,
                "origin": m.origin,
                "ts_ms": m.ts_ms,
                "at": format_ts_ms_iso(m.ts_ms),
                "text": m.text,
            })
        })
        .collect();

    Ok(json!({
        "ok": true,
        "channel": target_channel_name,
        "account_id": target_account_id,
        "thread_id": thread_id,
        "group_name": group_name,
        "total": final_msgs.len(),
        "messages": final_msgs,
    }))
}

#[derive(Debug, Deserialize)]
struct GetGroupMessagesArgs {
    thread_id: String,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    sender: Option<String>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    account_id: Option<String>,
}

/// `zalo_get_group_messages` tool handler.
pub struct ZaloGetGroupMessagesTool {
    state: Arc<ConnectorsState>,
    spec: ToolSpecMeta,
}

impl ZaloGetGroupMessagesTool {
    pub fn new(state: Arc<ConnectorsState>) -> Self {
        let spec = ToolSpecMeta {
            name: "zalo_get_group_messages".to_string(),
            description: "Đọc lịch sử tin nhắn gần đây trong một nhóm Zalo cụ thể (theo thread_id lấy từ zalo_list_groups), hỗ trợ lọc theo tên hoặc mã người gửi (sender) và từ khóa nội dung (query) không phân biệt dấu tiếng Việt.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "thread_id": {
                        "type": "string",
                        "description": "Mã thread_id của nhóm Zalo cần đọc lịch sử tin nhắn (bắt buộc lấy từ zalo_list_groups)."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 200,
                        "description": "Số tin nhắn gần nhất cần lấy (mặc định 50, tối đa 200)."
                    },
                    "sender": {
                        "type": "string",
                        "description": "Lọc theo tên hiển thị (không phân biệt dấu/hoa thường) hoặc sender_id của thành viên cần xem tin nhắn (tùy chọn)."
                    },
                    "query": {
                        "type": "string",
                        "description": "Lọc theo từ khóa trong nội dung tin nhắn không phân biệt dấu tiếng Việt (tùy chọn)."
                    },
                    "account_id": {
                        "type": "string",
                        "description": "Mã tài khoản Zalo cá nhân sở hữu nhóm (tùy chọn)."
                    }
                },
                "required": ["thread_id"],
                "additionalProperties": false
            }),
            timeout_s: 30.0,
            max_result_chars: 24000,
            read_only: true,
            prompt_args: vec![],
            network: ToolNetwork::Internal,
        };
        Self { state, spec }
    }
}

#[async_trait]
impl ToolHandler for ZaloGetGroupMessagesTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    fn audience(&self) -> ToolAudience {
        ToolAudience::Internal
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        if let Err(out) = check_caller_allowed(ctx) {
            return out;
        }
        let qc_guard = match resolve_qc_zalo_policy(&self.state, ctx).await {
            Ok(v) => v,
            Err(out) => return out,
        };

        let parsed: GetGroupMessagesArgs = match serde_json::from_value(args) {
            Ok(v) => v,
            Err(err) => {
                return ToolOutput::err(format!(
                    "Tham số zalo_get_group_messages không hợp lệ: {err}"
                ));
            }
        };

        let thread_id = parsed.thread_id.trim().to_string();
        if let Some((ref store, ref policy)) = qc_guard {
            if !thread_id.is_empty() && !policy.is_group_allowed(&thread_id) {
                store
                    .record_event(
                        "zalo_read_denied",
                        Some(&policy.channel_id),
                        None,
                        Some(&policy.name),
                        None,
                        Some(&format!("tool denied group thread_id={thread_id}")),
                    )
                    .await;
                return ToolOutput::err(format!(
                    "Kênh Quick Connect không có quyền đọc tin nhắn nhóm Zalo '{thread_id}'."
                ));
            }
        }

        let limit = parsed.limit.unwrap_or(50);
        let policy_ref = qc_guard.as_ref().map(|(_, p)| p);
        let payload = match read_zalo_group_messages(
            &self.state,
            &thread_id,
            parsed.account_id.as_deref(),
            limit,
            parsed.sender.as_deref(),
            parsed.query.as_deref(),
            policy_ref,
        )
        .await
        {
            Ok(v) => v,
            Err(err) => {
                if let (Some((store, policy)), ZaloSendError::Forbidden(ref reason)) =
                    (&qc_guard, &err)
                {
                    store
                        .record_event(
                            "zalo_read_denied",
                            Some(&policy.channel_id),
                            None,
                            Some(&policy.name),
                            None,
                            Some(reason),
                        )
                        .await;
                }
                return ToolOutput::err(err.into_message());
            }
        };

        let total = payload.get("total").and_then(Value::as_u64).unwrap_or(0);
        if let Some((ref store, ref policy)) = qc_guard {
            let detail = format!("thread_id={thread_id} total={total}");
            store
                .record_event(
                    "zalo_messages_read",
                    Some(&policy.channel_id),
                    None,
                    Some(&policy.name),
                    None,
                    Some(&detail),
                )
                .await;
        }

        match serde_json::to_string_pretty(&payload) {
            Ok(text) => ToolOutput::ok(text).with_detail(json!({
                "thread_id": thread_id,
                "total": total,
            })),
            Err(err) => ToolOutput::err(format!(
                "Không thể định dạng lịch sử tin nhắn nhóm Zalo: {err}"
            )),
        }
    }
}

/// The only Zalo tools the `zalo_tools` plugin registers (owner decision 22/12/2026, A2).
/// The 5 large tools (`zalo_business_profile`, `zalo_rich_messaging`, `zalo_group_admin`,
/// `zalo_contacts_friends_labels`, `zalo_reminders_polls_notes`) stay in the code
/// (`social_action_tools`, `admin_action_tools`) but are not registered: every operation they
/// wrap is still reachable through `zalo_call_api` and the shared executor.
pub const ZALO_TOOL_NAMES: &[&str] = &[
    "zalo_list_groups",
    "zalo_get_group_messages",
    "zalo_send_group_message",
    "zalo_list_capabilities",
    "zalo_call_api",
    "zalo_recent_events",
];

/// Returns the agent tools registered by the `zalo_tools` plugin (exactly `ZALO_TOOL_NAMES`).
pub fn connector_tools(state: Arc<ConnectorsState>) -> Vec<Arc<dyn ToolHandler>> {
    let mut out: Vec<Arc<dyn ToolHandler>> = vec![
        Arc::new(ZaloListGroupsTool::new(state.clone())),
        Arc::new(ZaloGetGroupMessagesTool::new(state.clone())),
        Arc::new(ZaloSendGroupMessageTool::new(state.clone())),
    ];
    out.extend(super::zalo_actions_core::core_action_tools(state));
    out.retain(|tool| ZALO_TOOL_NAMES.contains(&tool.spec().name.as_str()));
    out
}
