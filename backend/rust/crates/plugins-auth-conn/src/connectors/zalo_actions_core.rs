//! Core shared helpers, security guards, and generic Zalo action tools (`zalo_list_capabilities`,
//! `zalo_call_api`, `zalo_recent_events`) backed by the signed Zalo connector callback routes
//! (`POST /actions/catalog`, `POST /actions/execute`, `POST /events`).

use std::sync::Arc;

use agent_proto::{ToolAudience, ToolContext, ToolHandler, ToolNetwork, ToolOutput, ToolSpecMeta};
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::connectors::owners::OPS_CHANNEL_PREFIX;
use crate::connectors::plugin::ConnectorsState;
use crate::connectors::tools::{
    agent_send_guard, agent_session_id, agent_source_name, draft_created_output,
    notify_owner_of_draft, send_guard_error_output, ZaloSendError, DRAFT_ATTACHMENTS_UNSUPPORTED,
};
use crate::quick_connect::{QuickConnectPolicy, ZaloActionKind, QC_CHANNEL_PREFIX};
use crate::send_guard::{count_chars, NewDraft, Recipient, RecipientKind, SendRequest, SendSource};

const MAX_ATTACHMENT_B64_CHARS: usize = 28_000_000;

/// Full list of extended Zalo operator/action tool names enforced by `ChannelToolsHook`
/// and internal-only channel guards.
pub const EXTENDED_ZALO_TOOLS: &[&str] = &[
    "zalo_list_capabilities",
    "zalo_call_api",
    "zalo_reminders_polls_notes",
    "zalo_contacts_friends_labels",
    "zalo_rich_messaging",
    "zalo_group_admin",
    "zalo_business_profile",
    "zalo_recent_events",
];

/// `zca-js` API methods blocked from dynamic execution to protect session credentials and
/// transport internals.
pub const FORBIDDEN_ZCA_ACTIONS: &[&str] = &[
    "getContext",
    "getCookie",
    "keepAlive",
    "custom",
    "listener",
    "zpwServiceMap",
];

/// Returns `true` if `name` is one of the extended Zalo action tools.
pub fn is_zalo_extended_tool(name: &str) -> bool {
    EXTENDED_ZALO_TOOLS.contains(&name)
}

/// Returns `true` if `action` (trimmed, ASCII case-insensitive) is blocked from dynamic dispatch.
pub fn is_forbidden_zca_action(action: &str) -> bool {
    let trimmed = action.trim();
    FORBIDDEN_ZCA_ACTIONS
        .iter()
        .any(|item| item.eq_ignore_ascii_case(trimmed))
}

/// Trims an optional string and discards empty results.
pub(crate) fn clean_opt_str(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// Requires a non-empty trimmed string parameter, returning a user-facing `ToolOutput` error when missing.
pub(crate) fn req_str(v: Option<String>, field: &str) -> Result<String, ToolOutput> {
    clean_opt_str(v).ok_or_else(|| ToolOutput::err(format!("Thiếu tham số bắt buộc '{field}'.")))
}

/// Resolves a Zalo `ThreadType` integer (`0` = user, `1` = group) from optional `is_group` or `thread_type`.
pub(crate) fn parse_thread_type(raw: Option<&str>, is_group: Option<bool>) -> i64 {
    if let Some(flag) = is_group {
        return if flag { 1 } else { 0 };
    }
    if let Some(val) = raw.map(str::trim) {
        if val == "1" || val.eq_ignore_ascii_case("group") {
            return 1;
        }
    }
    0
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

fn normalize_account_id(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim)
        .map(|s| s.strip_prefix("zalo-").unwrap_or(s))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn event_thread_id(ev: &Value) -> Option<String> {
    match ev.get("thread_id") {
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

/// Validates attachment filename and content (either Base64 or plain text) and returns the
/// JSON marker `{ "__attachment_base64": ..., "filename": ... }` hydrated by `hydrateZcaArgs`
/// in `zca-catalog.ts`.
pub(crate) fn build_attachment_source_value(
    filename: &str,
    content_base64: Option<&str>,
    content_text: Option<&str>,
) -> Result<Value, ToolOutput> {
    let clean_name = filename.trim();
    if clean_name.is_empty() {
        return Err(ToolOutput::err(
            "Tên file đính kèm (filename) không được để trống.",
        ));
    }
    if clean_name.len() > 255 {
        return Err(ToolOutput::err(format!(
            "Tên file đính kèm '{clean_name}' vượt quá 255 ký tự."
        )));
    }
    if clean_name.contains('/') || clean_name.contains('\\') || clean_name.contains("..") {
        return Err(ToolOutput::err(format!(
            "Tên file đính kèm '{clean_name}' không hợp lệ (không được chứa '/', '\\' hoặc '..')."
        )));
    }
    if clean_name.chars().any(char::is_control) {
        return Err(ToolOutput::err(format!(
            "Tên file đính kèm '{clean_name}' không hợp lệ (chứa ký tự điều khiển)."
        )));
    }
    let has_ext = clean_name
        .rsplit_once('.')
        .is_some_and(|(stem, ext)| !stem.is_empty() && !ext.is_empty());
    if !has_ext {
        return Err(ToolOutput::err(format!(
            "Tên file đính kèm '{clean_name}' phải có đuôi mở rộng hợp lệ (ví dụ: bao-cao.csv, anh.jpg)."
        )));
    }

    let cleaned_b64 = content_base64
        .map(strip_data_url_prefix)
        .map(|s| {
            s.chars()
                .filter(|c| !c.is_ascii_whitespace())
                .collect::<String>()
        })
        .filter(|s| !s.is_empty());

    let text_opt = content_text.filter(|s| !s.is_empty());

    let b64 = if let Some(raw_b64) = cleaned_b64 {
        raw_b64
    } else if let Some(txt) = text_opt {
        if clean_name.to_ascii_lowercase().ends_with(".csv") && !txt.starts_with('\u{FEFF}') {
            let mut buf = Vec::with_capacity(3 + txt.len());
            buf.extend_from_slice("\u{FEFF}".as_bytes());
            buf.extend_from_slice(txt.as_bytes());
            BASE64_STANDARD.encode(&buf)
        } else {
            BASE64_STANDARD.encode(txt.as_bytes())
        }
    } else {
        return Err(ToolOutput::err(format!(
            "File đính kèm '{clean_name}' phải cung cấp 'content_base64' hoặc 'content_text'."
        )));
    };

    if b64.len() > MAX_ATTACHMENT_B64_CHARS {
        return Err(ToolOutput::err(format!(
            "File đính kèm '{clean_name}' vượt quá giới hạn dung lượng cho phép ({MAX_ATTACHMENT_B64_CHARS} ký tự Base64)."
        )));
    }

    Ok(json!({
        "__attachment_base64": b64,
        "filename": clean_name,
    }))
}

/// Enforces caller authorization for extended Zalo tools:
/// - Denies group turns (`ctx.is_group`) to prevent group prompt injection.
/// - Denies external Zalo channels (`zalo` / `zalo-*`).
/// - For Quick Connect (`qc-*`) channels, verifies active Zalo permission and optional allowed group scope.
pub(crate) async fn check_zalo_operator_caller(
    state: &ConnectorsState,
    ctx: &ToolContext,
    allow_qc_group_thread: Option<&str>,
) -> Result<Option<QuickConnectPolicy>, ToolOutput> {
    if ctx.is_group {
        return Err(ToolOutput::err(
            "Không được phép gọi công cụ tác vụ Zalo mở rộng từ bên trong cuộc trò chuyện nhóm.",
        ));
    }
    if ctx
        .channel
        .as_deref()
        .is_some_and(|ch| ch == "zalo" || ch.starts_with("zalo-"))
    {
        return Err(ToolOutput::err(
            "Công cụ tác vụ Zalo mở rộng chỉ dành cho kênh điều hành nội bộ, không mở trên kênh chat Zalo bên ngoài.",
        ));
    }

    if let Some(channel_id) = ctx
        .channel
        .as_deref()
        .and_then(|ch| ch.strip_prefix(QC_CHANNEL_PREFIX))
    {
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

        let Some(raw_tid) = allow_qc_group_thread else {
            return Err(ToolOutput::err(
                "Kênh Quick Connect không được phép sử dụng công cụ quản trị Zalo này.",
            ));
        };
        let tid = raw_tid.trim();
        if !tid.is_empty() && !policy.is_group_allowed(tid) {
            store
                .record_event(
                    "zalo_action_denied",
                    Some(&policy.channel_id),
                    None,
                    Some(&policy.name),
                    None,
                    Some(&format!("denied group thread_id={tid}")),
                )
                .await;
            return Err(ToolOutput::err(format!(
                "Kênh Quick Connect không có quyền thao tác trên nhóm Zalo '{tid}'."
            )));
        }

        return Ok(Some(policy));
    }

    Ok(None)
}

/// Sends a signed JSON `POST` request to an active Zalo connector callback route.
async fn query_zalo_connector_core(
    state: &ConnectorsState,
    route: &str,
    payload: &Value,
) -> Result<Value, ZaloSendError> {
    let Some(ch) = super::tools::pick_zalo_channel(state) else {
        return Err(ZaloSendError::Unavailable(
            "Chưa có tài khoản Zalo nào đang hoạt động trên connector Zalo.".to_string(),
        ));
    };
    ch.query_connector(route, payload).await.map_err(|err| {
        ZaloSendError::Upstream(format!("Không thể gọi connector Zalo ({route}): {err}"))
    })
}

/// Sends a signed JSON `POST` request to an active Zalo connector callback route (tool form).
pub(crate) async fn query_zalo_connector(
    state: &ConnectorsState,
    route: &str,
    payload: &Value,
) -> Result<Value, ToolOutput> {
    query_zalo_connector_core(state, route, payload)
        .await
        .map_err(|err| ToolOutput::err(err.into_message()))
}

/// Core executor shared by tools and the Quick Connect HTTP route: rejects an empty or
/// forbidden action, then calls `POST /actions/execute` and returns the connector JSON.
pub(crate) async fn execute_zalo_action_core(
    state: &ConnectorsState,
    account_id: Option<&str>,
    action: &str,
    args: Vec<Value>,
    proactive: bool,
) -> Result<Value, ZaloSendError> {
    let action_name = action.trim();
    if action_name.is_empty() {
        return Err(ZaloSendError::BadInput(
            "Thiếu tên hàm Zalo API (action).".to_string(),
        ));
    }
    if is_forbidden_zca_action(action_name) {
        return Err(ZaloSendError::Forbidden(format!(
            "Hàm Zalo API '{action_name}' bị chặn vì lý do bảo mật phiên đăng nhập."
        )));
    }
    let acc = normalize_account_id(account_id);
    query_zalo_connector_core(
        state,
        "/actions/execute",
        &json!({
            "account_id": acc,
            "action": action_name,
            "args": args,
            "proactive": proactive,
        }),
    )
    .await
}

/// Fetches the raw action catalog via `POST /actions/catalog`.
pub(crate) async fn fetch_zalo_catalog(state: &ConnectorsState) -> Result<Value, ZaloSendError> {
    query_zalo_connector_core(state, "/actions/catalog", &json!({})).await
}

/// Finds one catalog entry by `action` (trimmed, ASCII case-insensitive).
pub(crate) fn find_catalog_action<'a>(catalog: &'a Value, action: &str) -> Option<&'a Value> {
    let needle = action.trim();
    catalog
        .get("actions")
        .and_then(Value::as_array)?
        .iter()
        .find(|item| {
            item.get("action")
                .and_then(Value::as_str)
                .is_some_and(|a| a.trim().eq_ignore_ascii_case(needle))
        })
}

/// Filters the catalog by category/kind/query (and drops `sample_args` unless asked),
/// always excluding `FORBIDDEN_ZCA_ACTIONS`. Returns
/// `{ok,total,matched,categories,running_accounts,actions}`.
pub(crate) fn filter_zalo_catalog(
    catalog: &Value,
    category: Option<&str>,
    kind: Option<&str>,
    query: Option<&str>,
    include_samples: bool,
) -> Value {
    fn clean(v: Option<&str>) -> Option<&str> {
        v.map(str::trim).filter(|s| !s.is_empty())
    }
    let all_actions = catalog
        .get("actions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let total = catalog
        .get("total")
        .and_then(Value::as_u64)
        .unwrap_or(all_actions.len() as u64);
    let categories = catalog
        .get("categories")
        .cloned()
        .unwrap_or_else(|| json!([]));
    let running_accounts = catalog
        .get("running_accounts")
        .cloned()
        .unwrap_or_else(|| json!([]));

    let cat_filter = clean(category);
    let kind_filter = clean(kind);
    let query_filter = clean(query).map(str::to_lowercase);

    let mut filtered: Vec<Value> = Vec::new();
    for item in all_actions {
        if item
            .get("action")
            .and_then(Value::as_str)
            .is_some_and(is_forbidden_zca_action)
        {
            continue;
        }
        if let Some(expected_cat) = cat_filter {
            let matched_cat = item
                .get("category")
                .and_then(Value::as_str)
                .is_some_and(|c| c.eq_ignore_ascii_case(expected_cat));
            if !matched_cat {
                continue;
            }
        }
        if let Some(expected_kind) = kind_filter {
            let matched_kind = item
                .get("kind")
                .and_then(Value::as_str)
                .is_some_and(|k| k.eq_ignore_ascii_case(expected_kind));
            if !matched_kind {
                continue;
            }
        }
        if let Some(ref needle) = query_filter {
            let matches_field = |key: &str| {
                item.get(key)
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.to_lowercase().contains(needle.as_str()))
            };
            if !(matches_field("action")
                || matches_field("summary")
                || matches_field("args_hint"))
            {
                continue;
            }
        }

        if !include_samples {
            if let Value::Object(mut obj) = item {
                obj.remove("sample_args");
                filtered.push(Value::Object(obj));
                continue;
            }
        }
        filtered.push(item);
    }

    json!({
        "ok": true,
        "total": total,
        "matched": filtered.len(),
        "categories": categories,
        "running_accounts": running_accounts,
        "actions": filtered,
    })
}

/// Executes a single safe `zca-js` API action via `POST /actions/execute` on the Zalo connector.
pub(crate) async fn execute_zalo_action(
    state: &ConnectorsState,
    account_id: Option<&str>,
    action: &str,
    args: Vec<Value>,
    proactive: bool,
) -> ToolOutput {
    let action_name = action.trim();
    let resp = match execute_zalo_action_core(state, account_id, action_name, args, proactive).await
    {
        Ok(val) => val,
        Err(err) => return ToolOutput::err(err.into_message()),
    };
    format_action_output(&resp, action_name)
}

/// Formats a connector `/actions/execute` response as a tool result.
pub(crate) fn format_action_output(resp: &Value, action_name: &str) -> ToolOutput {
    match serde_json::to_string_pretty(resp) {
        Ok(text) => ToolOutput::ok(text).with_detail(json!({
            "action": resp.get("action").and_then(Value::as_str).unwrap_or(action_name),
            "account_id": resp.get("account_id").cloned().unwrap_or(Value::Null),
            "category": resp.get("category").cloned().unwrap_or(Value::Null),
            "kind": resp.get("kind").cloned().unwrap_or(Value::Null),
            "ok": resp.get("ok").and_then(Value::as_bool).unwrap_or(true),
        })),
        Err(err) => ToolOutput::err(format!(
            "Thực thi '{action_name}' thành công nhưng không thể định dạng phản hồi JSON: {err}"
        )),
    }
}

#[derive(Debug, Default, Deserialize)]
struct ListCapabilitiesArgs {
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    include_samples: Option<bool>,
}

/// `zalo_list_capabilities` tool handler.
pub struct ZaloListCapabilitiesTool {
    state: Arc<ConnectorsState>,
    spec: ToolSpecMeta,
}

impl ZaloListCapabilitiesTool {
    pub fn new(state: Arc<ConnectorsState>) -> Self {
        let spec = ToolSpecMeta {
            name: "zalo_list_capabilities".to_string(),
            description: "Tra cứu danh mục toàn bộ các tính năng/hàm Zalo API an toàn hiện có trên connector Zalo (kèm danh sách tài khoản Zalo cá nhân đang chạy), hỗ trợ lọc theo nhóm tính năng (category), loại tác động (kind: read/write/send) và từ khóa (query).".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "category": {
                        "type": "string",
                        "enum": [
                            "messaging",
                            "reminders_notes_polls",
                            "friends_contacts",
                            "groups",
                            "conversations_labels",
                            "business_autoreply",
                            "profile_settings",
                            "stickers"
                        ],
                        "description": "Lọc theo nhóm tính năng Zalo (tùy chọn)."
                    },
                    "kind": {
                        "type": "string",
                        "enum": ["read", "write", "send"],
                        "description": "Lọc theo mức độ tác động: read (đọc), write (cập nhật/cấu hình), send (gửi tin/tương tác) (tùy chọn)."
                    },
                    "query": {
                        "type": "string",
                        "description": "Từ khóa tìm kiếm không phân biệt hoa thường trên tên action, mô tả summary hoặc args_hint (tùy chọn)."
                    },
                    "include_samples": {
                        "type": "boolean",
                        "description": "Có trả kèm sample_args minh họa hay không (mặc định false để tiết kiệm ngữ cảnh)."
                    }
                },
                "additionalProperties": false
            }),
            timeout_s: 20.0,
            max_result_chars: 32000,
            read_only: true,
            prompt_args: vec![],
            network: ToolNetwork::Internal,
        };
        Self { state, spec }
    }
}

#[async_trait]
impl ToolHandler for ZaloListCapabilitiesTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    fn audience(&self) -> ToolAudience {
        ToolAudience::Internal
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        if let Err(out) = check_zalo_operator_caller(&self.state, ctx, Some("")).await {
            return out;
        }

        let parsed: ListCapabilitiesArgs = if args.is_null() {
            ListCapabilitiesArgs::default()
        } else {
            match serde_json::from_value(args) {
                Ok(v) => v,
                Err(err) => {
                    return ToolOutput::err(format!(
                        "Tham số zalo_list_capabilities không hợp lệ: {err}"
                    ));
                }
            }
        };

        let catalog = match fetch_zalo_catalog(&self.state).await {
            Ok(val) => val,
            Err(err) => return ToolOutput::err(err.into_message()),
        };

        let include_samples = parsed.include_samples.unwrap_or(false);
        let result_json = filter_zalo_catalog(
            &catalog,
            parsed.category.as_deref(),
            parsed.kind.as_deref(),
            parsed.query.as_deref(),
            include_samples,
        );
        let total = result_json.get("total").cloned().unwrap_or(Value::Null);
        let matched = result_json.get("matched").cloned().unwrap_or(Value::Null);

        match serde_json::to_string_pretty(&result_json) {
            Ok(text) => ToolOutput::ok(text).with_detail(json!({
                "total": total,
                "matched": matched,
                "include_samples": include_samples,
            })),
            Err(err) => ToolOutput::err(format!(
                "Không thể định dạng danh mục tính năng Zalo: {err}"
            )),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct CallApiArgs {
    #[serde(default)]
    action: Option<String>,
    #[serde(default)]
    args: Option<Vec<Value>>,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    proactive: Option<bool>,
}

/// `zalo_call_api` universal tool handler for invoking any of the 142 safe `zca-js` methods.
pub struct ZaloCallApiTool {
    state: Arc<ConnectorsState>,
    spec: ToolSpecMeta,
}

impl ZaloCallApiTool {
    pub fn new(state: Arc<ConnectorsState>) -> Self {
        let spec = ToolSpecMeta {
            name: "zalo_call_api".to_string(),
            description: "Công cụ vạn năng gọi trực tiếp bất kỳ hàm Zalo API an toàn nào trong 142 hàm zca-js trên connector Zalo (dùng zalo_list_capabilities để tra tên action và args_hint trước khi gọi). Chỉ dành cho kênh điều hành nội bộ. Hàm loại gửi (send) khi chủ bật duyệt chỉ thành nháp chờ chủ duyệt, chưa gửi.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "description": "Tên chính xác của hàm zca-js cần gọi (ví dụ: getAllFriends, getGroupInfo, createReminder, sendLink...)."
                    },
                    "args": {
                        "type": "array",
                        "description": "Mảng tham số theo đúng thứ tự của hàm zca-js (mặc định []). Với tệp đính kèm có thể truyền object { \"__attachment_base64\": \"...\", \"filename\": \"ten.ext\" }."
                    },
                    "account_id": {
                        "type": "string",
                        "description": "Mã tài khoản Zalo cá nhân dùng để thực thi (tùy chọn; tự chọn tài khoản đang chạy nếu bỏ trống)."
                    },
                    "proactive": {
                        "type": "boolean",
                        "description": "Đánh dấu tác vụ chủ động cho bộ kiểm soát an toàn/KillSwitch của connector (mặc định true)."
                    }
                },
                "required": ["action"],
                "additionalProperties": false
            }),
            timeout_s: 35.0,
            max_result_chars: 32000,
            read_only: false,
            prompt_args: vec![],
            network: ToolNetwork::Internal,
        };
        Self { state, spec }
    }
}

#[async_trait]
impl ToolHandler for ZaloCallApiTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    fn audience(&self) -> ToolAudience {
        ToolAudience::Internal
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        if let Err(out) = check_zalo_operator_caller(&self.state, ctx, None).await {
            return out;
        }

        let parsed: CallApiArgs = match serde_json::from_value(args) {
            Ok(v) => v,
            Err(err) => {
                return ToolOutput::err(format!("Tham số zalo_call_api không hợp lệ: {err}"));
            }
        };

        let action = match req_str(parsed.action, "action") {
            Ok(v) => v,
            Err(out) => return out,
        };
        let call_args = parsed.args.unwrap_or_default();
        let proactive = parsed.proactive.unwrap_or(true);

        if is_forbidden_zca_action(&action) {
            return ToolOutput::err(format!(
                "Hàm Zalo API '{action}' bị chặn vì lý do bảo mật phiên đăng nhập."
            ));
        }

        // Kind and canonical name come from the connector catalog, never from the model.
        let catalog = match fetch_zalo_catalog(&self.state).await {
            Ok(c) => c,
            Err(err) => {
                return ToolOutput::err(format!(
                    "Chưa gọi '{action}': không tra được danh mục hàm Zalo để biết loại hàm ({}).",
                    err.into_message()
                ));
            }
        };
        let Some(entry) = find_catalog_action(&catalog, &action) else {
            return ToolOutput::err(format!(
                "Không có hàm Zalo '{action}' trong danh mục. Dùng zalo_list_capabilities để tra tên đúng."
            ));
        };
        let canonical = entry
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&action)
            .to_string();
        let kind = ZaloActionKind::from_catalog(entry.get("kind").and_then(Value::as_str));

        // Owner's private chat (`ops-*`): write-kind actions only on the dashboard (L7 (e)).
        // The channel is set by code on the turn, never by the model; `http-ops` is unaffected.
        let on_owner_channel = ctx
            .channel
            .as_deref()
            .is_some_and(|ch| ch.starts_with(OPS_CHANNEL_PREFIX));
        if on_owner_channel && kind == ZaloActionKind::Write {
            return ToolOutput::err("Thao tác này chỉ làm được trên bảng điều khiển.");
        }

        // read / write, and send-kind signals (typing / seen / delivered): unchanged behaviour,
        // no draft, no limit, no ledger line.
        if kind != ZaloActionKind::Send || is_signal_action(&canonical) {
            return execute_zalo_action(
                &self.state,
                parsed.account_id.as_deref(),
                &canonical,
                call_args,
                proactive,
            )
            .await;
        }

        // send: through the send guard; no guard → refuse.
        let sg = match agent_send_guard(&self.state).await {
            Ok(v) => v,
            Err(out) => return out,
        };
        let Some(account_id) = resolve_call_account(&catalog, parsed.account_id.as_deref()) else {
            return ToolOutput::err(
                "Chưa gửi: chưa có tài khoản Zalo cá nhân nào đang chạy để thực hiện lệnh gửi.",
            );
        };
        let recipients = call_recipients(entry, &canonical, &call_args);
        let first = recipients
            .first()
            .cloned()
            .unwrap_or_else(|| Recipient::new(format!("?{canonical}"), RecipientKind::Unknown, None));
        let source_name = agent_source_name(ctx, None);

        if sg.requires_approval {
            if args_carry_attachment(&call_args) {
                return ToolOutput::err(DRAFT_ATTACHMENTS_UNSUPPORTED);
            }
            let summary = entry.get("summary").and_then(Value::as_str).unwrap_or_default();
            let draft = NewDraft {
                session_id: agent_session_id(ctx),
                source_name,
                account_id: account_id.clone(),
                action: canonical.clone(),
                // Shape B: the positional `args` array of `POST /connect/zalo/call`.
                args: Value::Array(call_args.clone()),
                recipient: first,
                text: Some(call_draft_text(&canonical, summary, &call_args, recipients.len())),
                // Only the message text counts for the ledger, not the summary lines; 0 if none.
                text_chars: Some(call_text_chars(&call_args)),
                attachments: 0,
            };
            return match sg.guard.create_draft(draft).await {
                Ok(view) => {
                    let told_owner = notify_owner_of_draft(&self.state, ctx, &view).await;
                    draft_created_output(&view, recipients.len(), told_owner)
                }
                Err(err) => send_guard_error_output(err),
            };
        }

        // Direct mode: hold one place per recipient before sending; any refusal stops the call.
        let text_chars = call_text_chars(&call_args);
        let mut permits = Vec::with_capacity(recipients.len());
        for recipient in recipients {
            match sg
                .guard
                .reserve(SendRequest {
                    source: SendSource::Agent,
                    source_name: source_name.clone(),
                    account_id: account_id.clone(),
                    action: canonical.clone(),
                    recipient,
                    text_chars,
                })
                .await
            {
                Ok(p) => permits.push(p),
                // Permits already held are dropped here, which releases their places.
                Err(err) => return send_guard_error_output(err),
            }
        }

        match execute_zalo_action_core(&self.state, Some(&account_id), &canonical, call_args, proactive)
            .await
        {
            Ok(resp) => {
                for permit in permits {
                    permit.sent().await;
                }
                format_action_output(&resp, &canonical)
            }
            Err(err) => {
                let reason = match &err {
                    ZaloSendError::BadInput(_) => "bad_input",
                    ZaloSendError::Forbidden(_) => "forbidden",
                    ZaloSendError::NotFound(_) => "not_found",
                    ZaloSendError::Unavailable(_) => "unavailable",
                    ZaloSendError::Upstream(_) => "upstream",
                };
                for permit in permits {
                    permit.failed(reason).await;
                }
                ToolOutput::err(err.into_message())
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Rút người nhận / nội dung của một lệnh gửi gọi qua `zalo_call_api` (theo danh mục)
// `/connect/zalo/call` (web/routes.rs) dùng chung các hàm này để cửa P1 và P2 đếm chung một
// cặp (tài khoản, người nhận).
// ---------------------------------------------------------------------------

/// Hàm loại `send` trong danh mục mà chỉ là tín hiệu, không phải tin nhắn: không qua phanh gửi
/// (không nháp, không tính trần, không ghi sổ) ở cả công cụ `zalo_call_api` lẫn
/// `/connect/zalo/call`. So theo tên chuẩn của danh mục. Mọi hàm `send` khác vẫn qua phanh.
pub(crate) const SIGNAL_ACTIONS: &[&str] = &["sendTypingEvent", "sendSeenEvent", "sendDeliveredEvent"];

/// Tên chuẩn `action` có phải hàm tín hiệu được miễn phanh không.
pub(crate) fn is_signal_action(action: &str) -> bool {
    SIGNAL_ACTIONS.contains(&action.trim())
}

/// Mã người nhận từ một giá trị tham số: chuỗi khác rỗng hoặc số.
fn recipient_id_of(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Một hay nhiều mã (chuỗi, số, hoặc mảng của chúng).
fn recipient_ids_of(value: &Value) -> Vec<String> {
    match value {
        Value::Array(items) => items.iter().filter_map(recipient_id_of).collect(),
        other => recipient_id_of(other).into_iter().collect(),
    }
}

/// `ThreadType` của Zalo (0 người, 1 nhóm) hoặc chuỗi "user"/"group"; thiếu thì không rõ.
fn thread_kind_of(value: Option<&Value>) -> RecipientKind {
    match value {
        Some(Value::Number(n)) => RecipientKind::from_hint(Some(&n.to_string())),
        Some(Value::String(s)) => RecipientKind::from_hint(Some(s)),
        _ => RecipientKind::Unknown,
    }
}

/// Tên tham số theo vị trí từ `args_hint` của danh mục, tách theo dấu phẩy ở mức ngoài cùng:
/// `"(message: MessageContent | string, threadId: string, type?: ThreadType)"` →
/// `["message", "threadId", "type"]`.
fn param_names_from_hint(hint: &str) -> Vec<String> {
    let inner = hint.trim();
    let inner = inner.strip_prefix('(').unwrap_or(inner);
    let inner = inner.strip_suffix(')').unwrap_or(inner);
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    for c in inner.chars() {
        match c {
            '{' | '[' | '(' | '<' => {
                depth += 1;
                current.push(c);
            }
            '}' | ']' | ')' | '>' => {
                depth -= 1;
                current.push(c);
            }
            ',' if depth == 0 => parts.push(std::mem::take(&mut current)),
            _ => current.push(c),
        }
    }
    if !current.trim().is_empty() {
        parts.push(current);
    }
    parts
        .iter()
        .map(|p| {
            p.split(':')
                .next()
                .unwrap_or_default()
                .trim()
                .trim_end_matches('?')
                .trim()
                .to_string()
        })
        .collect()
}

/// Người nhận của một lệnh gửi, rút theo tên tham số trong `args_hint` của danh mục:
/// 1. `threadId` / `threadIds` → mã hội thoại, loại theo tham số `type` (0 người, 1 nhóm);
/// 2. `dest` (object) → `dest.threadId`, `dest.type`;
/// 3. `userId` / `memberId` → người; `groupId` → nhóm (một mã hoặc mảng mã);
/// 4. object có `members` (tạo nhóm) → từng thành viên là người.
///
/// Không rút được thì một người nhận `?<tên hàm>` loại không rõ.
pub(crate) fn call_recipients(entry: &Value, action: &str, args: &[Value]) -> Vec<Recipient> {
    let names = entry
        .get("args_hint")
        .and_then(Value::as_str)
        .map(param_names_from_hint)
        .unwrap_or_default();
    let arg_of = |name: &str| -> Option<&Value> {
        names
            .iter()
            .position(|n| n == name)
            .and_then(|i| args.get(i))
            .filter(|v| !v.is_null())
    };
    let thread_type = thread_kind_of(arg_of("type"));
    let to_recipients = |ids: Vec<String>, kind: RecipientKind| -> Vec<Recipient> {
        ids.into_iter().map(|id| Recipient::new(id, kind, None)).collect()
    };

    let mut out = if let Some(v) = arg_of("threadId").or_else(|| arg_of("threadIds")) {
        to_recipients(recipient_ids_of(v), thread_type)
    } else if let Some(dest) = arg_of("dest") {
        dest.get("threadId")
            .and_then(recipient_id_of)
            .map(|id| to_recipients(vec![id], thread_kind_of(dest.get("type"))))
            .unwrap_or_default()
    } else if let Some(v) = arg_of("userId").or_else(|| arg_of("memberId")) {
        to_recipients(recipient_ids_of(v), RecipientKind::Person)
    } else if let Some(v) = arg_of("groupId") {
        to_recipients(recipient_ids_of(v), RecipientKind::Group)
    } else if let Some(members) = args.iter().find_map(|a| a.get("members")) {
        to_recipients(recipient_ids_of(members), RecipientKind::Person)
    } else {
        Vec::new()
    };

    if out.is_empty() {
        out.push(Recipient::new(format!("?{action}"), RecipientKind::Unknown, None));
    }
    out
}

/// Chữ chính của một lệnh gửi: chuỗi ở tham số đầu, hoặc trường `msg` / `message` / `title` /
/// `question` của object đầu.
fn call_main_text(args: &[Value]) -> Option<String> {
    match args.first()? {
        Value::String(s) => Some(s.clone()),
        Value::Object(map) => ["msg", "message", "title", "question"]
            .iter()
            .find_map(|k| map.get(*k).and_then(Value::as_str).map(str::to_string)),
        _ => None,
    }
}

/// Số ký tự chữ của lệnh gửi (để ghi sổ; không lưu nội dung).
pub(crate) fn call_text_chars(args: &[Value]) -> u32 {
    call_main_text(args).map(|t| count_chars(&t)).unwrap_or(0)
}

/// Có tệp đính kèm trong tham số không: marker `__attachment_base64`, trường `attachments`
/// khác rỗng, hoặc `avatarSource`.
fn args_carry_attachment(args: &[Value]) -> bool {
    fn walk(v: &Value, depth: usize) -> bool {
        if depth > 8 {
            return false;
        }
        match v {
            Value::Object(map) => map.iter().any(|(k, val)| {
                k == "__attachment_base64"
                    || (k == "attachments"
                        && !val.is_null()
                        && val.as_array().is_none_or(|a| !a.is_empty()))
                    || (k == "avatarSource" && !val.is_null())
                    || walk(val, depth + 1)
            }),
            Value::Array(items) => items.iter().any(|item| walk(item, depth + 1)),
            _ => false,
        }
    }
    args.iter().any(|a| walk(a, 0))
}

/// Nội dung nháp để chủ đọc trước khi duyệt: số người nhận (nếu nhiều), chữ chính, hàm và
/// tham số gọi nguyên văn (cắt bớt nếu dài).
fn call_draft_text(action: &str, summary: &str, args: &[Value], recipients: usize) -> String {
    let mut lines = Vec::new();
    if recipients > 1 {
        lines.push(format!(
            "Gửi tới {recipients} người nhận trong một lần gọi (nháp ghi người nhận đầu tiên)."
        ));
    }
    if let Some(text) = call_main_text(args).filter(|t| !t.trim().is_empty()) {
        lines.push(text);
    }
    let summary = summary.trim();
    if summary.is_empty() {
        lines.push(format!("Hàm Zalo: {action}"));
    } else {
        lines.push(format!("Hàm Zalo: {action} ({summary})"));
    }
    let raw = serde_json::to_string(args).unwrap_or_default();
    let shown: String = raw.chars().take(2000).collect();
    let cut = if shown.len() < raw.len() { " …" } else { "" };
    lines.push(format!("Tham số: {shown}{cut}"));
    lines.join("\n")
}

/// Tài khoản Zalo mà `/actions/execute` sẽ dùng: tài khoản model chọn (bỏ tiền tố `zalo-`),
/// không có thì tài khoản cá nhân đang chạy có mã nhỏ nhất (cùng luật chọn của connector).
fn resolve_call_account(catalog: &Value, requested: Option<&str>) -> Option<String> {
    if let Some(acc) = normalize_account_id(requested) {
        return Some(acc.to_string());
    }
    catalog
        .get("running_accounts")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(|a| a.get("account_id").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .min()
        .map(str::to_string)
}

#[derive(Debug, Default, Deserialize)]
struct RecentEventsArgs {
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    thread_id: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

/// `zalo_recent_events` tool handler for reading buffered realtime Zalo events.
pub struct ZaloRecentEventsTool {
    state: Arc<ConnectorsState>,
    spec: ToolSpecMeta,
}

impl ZaloRecentEventsTool {
    pub fn new(state: Arc<ConnectorsState>) -> Self {
        let spec = ToolSpecMeta {
            name: "zalo_recent_events".to_string(),
            description: "Đọc danh sách sự kiện thời gian thực gần đây được bộ đệm của connector Zalo ghi nhận (như reaction, undo, group_event, friend_event, typing...), hỗ trợ lọc theo tài khoản, loại sự kiện và thread_id.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "account_id": {
                        "type": "string",
                        "description": "Mã tài khoản Zalo cá nhân cần đọc sự kiện (tùy chọn)."
                    },
                    "kind": {
                        "type": "string",
                        "description": "Lọc theo loại sự kiện (ví dụ: reaction, undo, group_event, friend_event, typing...) (tùy chọn)."
                    },
                    "thread_id": {
                        "type": "string",
                        "description": "Lọc chỉ lấy sự kiện thuộc một thread_id cụ thể (tùy chọn)."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 200,
                        "description": "Số sự kiện gần nhất tối đa cần lấy trong khoảng 1..=200 (mặc định 50)."
                    }
                },
                "additionalProperties": false
            }),
            timeout_s: 20.0,
            max_result_chars: 24000,
            read_only: true,
            prompt_args: vec![],
            network: ToolNetwork::Internal,
        };
        Self { state, spec }
    }
}

#[async_trait]
impl ToolHandler for ZaloRecentEventsTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    fn audience(&self) -> ToolAudience {
        ToolAudience::Internal
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let qc_policy = match check_zalo_operator_caller(&self.state, ctx, Some("")).await {
            Ok(policy) => policy,
            Err(out) => return out,
        };

        let parsed: RecentEventsArgs = if args.is_null() {
            RecentEventsArgs::default()
        } else {
            match serde_json::from_value(args) {
                Ok(v) => v,
                Err(err) => {
                    return ToolOutput::err(format!(
                        "Tham số zalo_recent_events không hợp lệ: {err}"
                    ));
                }
            }
        };

        let acc = normalize_account_id(parsed.account_id.as_deref());
        let kind = clean_opt_str(parsed.kind);
        let thread_id = clean_opt_str(parsed.thread_id);
        let limit = parsed.limit.unwrap_or(50).clamp(1, 200);

        let resp = match query_zalo_connector(
            &self.state,
            "/events",
            &json!({
                "account_id": acc,
                "kind": kind,
                "limit": limit,
            }),
        )
        .await
        {
            Ok(val) => val,
            Err(out) => return out,
        };

        let events: Vec<Value> = resp
            .get("events")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|ev| {
                let ev_tid = event_thread_id(ev);
                if let Some(ref expected_tid) = thread_id {
                    if ev_tid.as_deref() != Some(expected_tid.as_str()) {
                        return false;
                    }
                }
                if let Some(ref policy) = qc_policy {
                    let is_group = ev.get("is_group").and_then(Value::as_bool) == Some(true);
                    if !is_group {
                        return false;
                    }
                    let Some(ref tid) = ev_tid else {
                        return false;
                    };
                    if !policy.is_group_allowed(tid) {
                        return false;
                    }
                }
                true
            })
            .collect();

        let total = events.len();
        let account_out = resp.get("account_id").cloned().unwrap_or(Value::Null);
        let channel_out = resp.get("channel").cloned().unwrap_or(Value::Null);
        let result_json = json!({
            "ok": resp.get("ok").and_then(Value::as_bool).unwrap_or(true),
            "account_id": account_out,
            "channel": channel_out,
            "total": total,
            "events": events,
        });

        match serde_json::to_string_pretty(&result_json) {
            Ok(text) => ToolOutput::ok(text).with_detail(json!({
                "account_id": result_json.get("account_id").cloned().unwrap_or(Value::Null),
                "total": total,
                "limit": limit,
            })),
            Err(err) => ToolOutput::err(format!(
                "Không thể định dạng danh sách sự kiện Zalo: {err}"
            )),
        }
    }
}

/// Returns the core extended Zalo action tools (`zalo_list_capabilities`, `zalo_call_api`,
/// `zalo_recent_events`) registered by `connector_tools`.
pub fn core_action_tools(state: Arc<ConnectorsState>) -> Vec<Arc<dyn ToolHandler>> {
    vec![
        Arc::new(ZaloListCapabilitiesTool::new(state.clone())),
        Arc::new(ZaloCallApiTool::new(state.clone())),
        Arc::new(ZaloRecentEventsTool::new(state)),
    ]
}
