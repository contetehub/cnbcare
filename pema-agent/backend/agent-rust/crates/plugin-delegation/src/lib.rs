//! Plugin `delegation`: công cụ giao việc giữa các nhân sự.
//!
//! Plugin chỉ đưa lời giao việc qua cổng `RoleDelegator` của máy chủ agent và dựng kết quả cho model.
//! Ai được giao cho ai, trần số việc, thời gian và token đều do cổng kiểm ngay trước khi chạy.

use std::sync::Arc;

use agent_proto::{
    AgentPlugin, DelegateReply, PluginBundle, PluginContext, RoleDelegator, ToolAudience,
    ToolContext, ToolHandler, ToolNetwork, ToolOutput, ToolSpecMeta, TraceStop, DELEGATE_HARD_S,
};
use anyhow::bail;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};

pub const DELEGATE_TOOL_NAME: &str = "delegate_task";
/// Trần độ dài câu trả lời của người nhận việc đưa lại cho model (ký tự Unicode).
const MAX_REPLY_CHARS: usize = 6_000;

#[derive(Debug, Default, Clone, Copy)]
pub struct DelegationPlugin;

impl DelegationPlugin {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl AgentPlugin for DelegationPlugin {
    fn name(&self) -> &str {
        "delegation"
    }

    async fn register(&self, ctx: PluginContext) -> anyhow::Result<PluginBundle> {
        let Some(delegator) = ctx.services.role_delegator() else {
            bail!("plugin `delegation` cần cổng giao việc của máy chủ agent");
        };
        let mut bundle = PluginBundle::default();
        bundle.tools.push(Arc::new(DelegateTaskTool {
            spec: delegate_task_spec(),
            delegator,
        }));
        Ok(bundle)
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DelegateArgs {
    role: String,
    task: String,
}

struct DelegateTaskTool {
    spec: ToolSpecMeta,
    delegator: Arc<dyn RoleDelegator>,
}

fn delegate_task_spec() -> ToolSpecMeta {
    ToolSpecMeta {
        name: DELEGATE_TOOL_NAME.to_string(),
        description: "Giao một việc cho nhân sự khác và chờ kết quả. Người nhận không thấy cuộc chat này: ghi đủ việc cần làm, đích, nội dung và điều kiện. Mỗi lần gọi một việc. Chỉ giao được cho nhân sự có trong lời dặn của bạn.".to_string(),
        parameters: json!({
            "type": "object",
            "properties": {
                "role": {
                    "type": "string",
                    "description": "Tên nhân sự nhận việc, đúng như trong lời dặn."
                },
                "task": {
                    "type": "string",
                    "description": "Lời giao việc đầy đủ, tối đa 4000 ký tự."
                }
            },
            "required": ["role", "task"],
            "additionalProperties": false
        }),
        // Dài hơn trần của cổng để cổng tự dừng và trả câu lỗi của nó trước.
        timeout_s: DELEGATE_HARD_S + 5.0,
        max_result_chars: 7_000,
        read_only: false,
        prompt_args: vec![],
        network: ToolNetwork::Internal,
    }
}

#[async_trait]
impl ToolHandler for DelegateTaskTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    fn audience(&self) -> ToolAudience {
        ToolAudience::Internal
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let Ok(parsed) = serde_json::from_value::<DelegateArgs>(args) else {
            return ToolOutput::err(
                "Tham số không hợp lệ: cần đúng hai chuỗi `role` và `task`.",
            );
        };
        match self
            .delegator
            .delegate(ctx, parsed.role.trim(), parsed.task.trim())
            .await
        {
            Ok(reply) => ToolOutput::ok(reply_text(&reply)).with_detail(json!({
                "role": reply.role,
                "session_id": reply.session_id,
                "turn_id": reply.turn_id,
                "stop": reply.stop.to_string(),
                "steps": reply.steps,
            })),
            Err(err) => ToolOutput::err(err.to_string()),
        }
    }
}

/// Dòng báo dừng giữa chừng đứng trước câu trả lời để model đọc thấy ngay.
fn reply_text(reply: &DelegateReply) -> String {
    let mut out = format!("Kết quả từ {}:\n", reply.title);
    if reply.stop != TraceStop::Completed {
        out.push_str(&format!(
            "(Dừng giữa chừng: {}; có thể chưa xong.)\n",
            reply.stop
        ));
    }
    let text = reply.text.trim();
    if text.is_empty() {
        out.push_str("(không có câu trả lời)");
        return out;
    }
    match text.char_indices().nth(MAX_REPLY_CHARS) {
        Some((end, _)) => {
            out.push_str(&text[..end]);
            out.push_str("… (đã cắt)");
        }
        None => out.push_str(text),
    }
    out
}
