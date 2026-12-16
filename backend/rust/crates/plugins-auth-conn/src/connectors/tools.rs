//! Agent tools exposed by the `connectors` plugin for Zalo group discovery and proactive dispatch:
//! - `zalo_list_groups`: queries connected Zalo personal accounts' groups via `POST /groups`.
//! - `zalo_send_group_message`: sends a proactive message/report to a target Zalo group via `POST /send`.

use std::collections::BTreeMap;
use std::sync::Arc;

use agent_proto::{ToolContext, ToolHandler, ToolNetwork, ToolOutput, ToolSpecMeta};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::connectors::channel::ConnectorChannel;
use crate::connectors::plugin::ConnectorsState;

const ZALO_CONNECTOR: &str = "zalo";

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
fn pick_zalo_channel(state: &ConnectorsState) -> Option<Arc<ConnectorChannel>> {
    let channels = state.channels_for_connector(ZALO_CONNECTOR);
    channels
        .iter()
        .find(|ch| ch.listening())
        .cloned()
        .or_else(|| channels.into_iter().next())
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

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        if let Err(out) = check_caller_allowed(ctx) {
            return out;
        }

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

        let Some(ch) = pick_zalo_channel(&self.state) else {
            return ToolOutput::err(
                "Chưa có tài khoản Zalo nào đang hoạt động trên connector Zalo.",
            );
        };

        let payload = json!({
            "refresh": refresh,
            "account_id": account_id,
            "include_disabled": true,
        });
        let resp = match ch.query_connector("/groups", &payload).await {
            Ok(v) => v,
            Err(err) => {
                return ToolOutput::err(format!(
                    "Không thể lấy danh sách nhóm từ connector Zalo: {err}"
                ));
            }
        };

        let groups = resp
            .get("groups")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let any_report_enabled = groups
            .iter()
            .any(|g| g.get("report_enabled").and_then(Value::as_bool) == Some(true));

        let filtered: Vec<Value> = if any_report_enabled && !include_disabled {
            groups
                .iter()
                .filter(|g| g.get("report_enabled").and_then(Value::as_bool) == Some(true))
                .cloned()
                .collect()
        } else {
            groups.clone()
        };

        let result_json = json!({
            "groups": filtered,
            "total": filtered.len(),
            "total_all": groups.len(),
            "whitelist_active": any_report_enabled,
        });

        match serde_json::to_string_pretty(&result_json) {
            Ok(text) => ToolOutput::ok(text).with_detail(json!({
                "total": filtered.len(),
                "total_all": groups.len(),
                "whitelist_active": any_report_enabled,
                "refresh": refresh,
                "include_disabled": include_disabled,
            })),
            Err(err) => ToolOutput::err(format!("Không thể định dạng kết quả nhóm Zalo: {err}")),
        }
    }
}

#[derive(Debug, Deserialize)]
struct SendGroupMessageArgs {
    thread_id: String,
    text: String,
    #[serde(default)]
    account_id: Option<String>,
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
            description: "Gửi báo cáo hoặc tin nhắn thông báo vào một nhóm Zalo cụ thể (theo thread_id lấy từ zalo_list_groups) thông qua tài khoản Zalo cá nhân.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "thread_id": {
                        "type": "string",
                        "description": "Mã thread_id của nhóm Zalo nhận tin (bắt buộc lấy từ zalo_list_groups)."
                    },
                    "text": {
                        "type": "string",
                        "description": "Nội dung báo cáo hoặc tin nhắn cần gửi vào nhóm Zalo."
                    },
                    "account_id": {
                        "type": "string",
                        "description": "Mã tài khoản Zalo cá nhân dùng để gửi (tùy chọn; tự động chọn tài khoản đang chạy sở hữu nhóm này nếu bỏ trống)."
                    }
                },
                "required": ["thread_id", "text"],
                "additionalProperties": false
            }),
            timeout_s: 30.0,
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

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        if let Err(out) = check_caller_allowed(ctx) {
            return out;
        }

        let parsed: SendGroupMessageArgs = match serde_json::from_value(args) {
            Ok(v) => v,
            Err(err) => {
                return ToolOutput::err(format!(
                    "Tham số zalo_send_group_message không hợp lệ: {err}"
                ));
            }
        };

        let thread_id = parsed.thread_id.trim().to_string();
        if thread_id.is_empty() {
            return ToolOutput::err("Thiếu mã thread_id của nhóm Zalo nhận tin.");
        }
        if parsed.text.trim().is_empty() {
            return ToolOutput::err("Nội dung tin nhắn (text) không được để trống.");
        }
        let requested_account_id = parsed
            .account_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let Some(any_zalo_ch) = pick_zalo_channel(&self.state) else {
            return ToolOutput::err(
                "Chưa có tài khoản Zalo nào đang hoạt động trên connector Zalo.",
            );
        };

        let mut groups = match any_zalo_ch
            .query_connector(
                "/groups",
                &json!({
                    "refresh": false,
                    "account_id": Value::Null,
                    "include_disabled": true,
                }),
            )
            .await
        {
            Ok(v) => v
                .get("groups")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            Err(err) => {
                return ToolOutput::err(format!(
                    "Không thể tra cứu danh sách nhóm từ connector Zalo: {err}"
                ));
            }
        };

        if find_matching_group(&groups, &thread_id, requested_account_id).is_none() {
            groups = match any_zalo_ch
                .query_connector(
                    "/groups",
                    &json!({
                        "refresh": true,
                        "account_id": Value::Null,
                        "include_disabled": true,
                    }),
                )
                .await
            {
                Ok(v) => v
                    .get("groups")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
                Err(err) => {
                    return ToolOutput::err(format!(
                        "Không thể đồng bộ danh sách nhóm từ connector Zalo: {err}"
                    ));
                }
            };
        }

        let Some(matched) = find_matching_group(&groups, &thread_id, requested_account_id) else {
            return match requested_account_id {
                Some(acc) => ToolOutput::err(format!(
                    "Không tìm thấy nhóm Zalo với thread_id '{thread_id}' trên tài khoản Zalo '{acc}' đang chạy."
                )),
                None => ToolOutput::err(format!(
                    "Không tìm thấy nhóm Zalo với thread_id '{thread_id}' trên tài khoản Zalo cá nhân đang chạy."
                )),
            };
        };

        let target_account_id = matched
            .get("account_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if target_account_id.is_empty() {
            return ToolOutput::err(format!(
                "Không xác định được tài khoản Zalo sở hữu nhóm '{thread_id}'."
            ));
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

        let account_has_whitelist = groups.iter().any(|g| {
            g.get("account_id").and_then(Value::as_str) == Some(target_account_id.as_str())
                && g.get("report_enabled").and_then(Value::as_bool) == Some(true)
        });
        if account_has_whitelist && !report_enabled {
            return ToolOutput::err(format!(
                "Nhóm '{group_name}' ({thread_id}) chưa được bật quyền 'Nhận báo cáo AI' trên Dashboard Zalo."
            ));
        }

        if !is_running {
            return ToolOutput::err(format!(
                "Tài khoản Zalo '{target_account_id}' sở hữu nhóm '{group_name}' ({thread_id}) hiện chưa chạy."
            ));
        }

        let target_channel_name = format!("zalo-{target_account_id}");
        let Some(target_ch) = self.state.channel_by_name(&target_channel_name) else {
            return ToolOutput::err(format!(
                "Kênh '{target_channel_name}' chưa được đăng ký hoặc chưa chạy trên connector Zalo."
            ));
        };

        let delivery_id = format!("zalo-grp-{}", Uuid::new_v4());
        let mut metadata = BTreeMap::new();
        metadata.insert("thread_type".to_string(), "group".to_string());
        metadata.insert("proactive".to_string(), "1".to_string());

        let resp = match target_ch
            .send_proactive_message(&delivery_id, &thread_id, &parsed.text, metadata)
            .await
        {
            Ok(v) => v,
            Err(err) => {
                return ToolOutput::err(format!(
                    "Gửi tin nhắn vào nhóm Zalo '{group_name}' ({thread_id}) thất bại: {err}"
                ));
            }
        };

        let result_json = json!({
            "ok": true,
            "delivery_id": delivery_id,
            "channel": target_channel_name,
            "account_id": target_account_id,
            "thread_id": thread_id,
            "group_name": group_name,
            "sent_parts": resp.get("sent"),
        });

        match serde_json::to_string_pretty(&result_json) {
            Ok(text) => ToolOutput::ok(text).with_detail(result_json),
            Err(err) => ToolOutput::err(format!("Đã gửi tin nhưng không thể định dạng phản hồi: {err}")),
        }
    }
}

/// Returns all agent tools provided by the `connectors` plugin.
pub fn connector_tools(state: Arc<ConnectorsState>) -> Vec<Arc<dyn ToolHandler>> {
    vec![
        Arc::new(ZaloListGroupsTool::new(state.clone())),
        Arc::new(ZaloSendGroupMessageTool::new(state)),
    ]
}
