//! Core shared helpers, security guards, and generic Zalo action tools (`zalo_list_capabilities`,
//! `zalo_call_api`, `zalo_recent_events`) backed by the signed Zalo connector callback routes
//! (`POST /actions/catalog`, `POST /actions/execute`, `POST /events`).

use std::sync::Arc;

use agent_proto::{ToolContext, ToolHandler, ToolNetwork, ToolOutput, ToolSpecMeta};
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::connectors::plugin::ConnectorsState;
use crate::connectors::tools::ZaloSendError;
use crate::quick_connect::{QuickConnectPolicy, QC_CHANNEL_PREFIX};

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

    match serde_json::to_string_pretty(&resp) {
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
            description: "Công cụ vạn năng gọi trực tiếp bất kỳ hàm Zalo API an toàn nào trong 142 hàm zca-js trên connector Zalo (dùng zalo_list_capabilities để tra tên action và args_hint trước khi gọi). Chỉ dành cho kênh điều hành nội bộ.".to_string(),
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

        execute_zalo_action(
            &self.state,
            parsed.account_id.as_deref(),
            &action,
            call_args,
            proactive,
        )
        .await
    }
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
