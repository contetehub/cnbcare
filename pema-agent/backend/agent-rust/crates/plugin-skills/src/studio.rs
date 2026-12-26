//! The chat that helps administrators write skills: a conversation with the agent's own model that has three
//! tools of its own (read the items, read one, save one) and nothing else. It is not the agent
//! end users talk to and it shares none of its tools, so an end user can never reach it.
//!
//! What it saves goes through the same check as an item written any other way. A new item is a
//! draft until an administrator presses "Dùng" on the page; a change to an item already in use takes effect at
//! once and the page offers to undo it (every save is a version). Conversations live in this
//! process's memory: a restart starts them over.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_proto::{
    session_id_for, valid_channel_name, Block, LlmRequest, Message, ModelError, ModelRouter,
    ReasoningEffort, Role, StopReason, TokenMeter, ToolSchema, Usage,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::check::valid_name;
use crate::models::{Item, KINDS, STATUSES};
use crate::plugin::{SkillsRuntime, PLUGIN_NAME};
use crate::scope::scopes_text;
use crate::store::StoreError;

/// Most model calls of one turn.
pub const MAX_STEPS: usize = 8;
/// Most tokens of one answer.
pub const MAX_OUTPUT_TOKENS: u32 = 4096;
/// Longest turn.
pub const MAX_TURN_S: f64 = 180.0;
/// Most channels or plugins the page may name.
pub const MAX_KNOWN: usize = 50;
/// Most messages a conversation keeps.
const MAX_HISTORY: usize = 80;
/// Longest tool result the model reads.
const MAX_RESULT_CHARS: usize = 20_500;

const SYSTEM: &str = r#"Bạn là trợ lý soạn "kỹ năng" cho agent chăm sóc khách của một cơ sở kinh doanh.
Người nói chuyện với bạn là nhân viên của cơ sở, không phải khách.

Việc của bạn: nghe nhân viên mô tả một cách làm việc, hỏi lại ngắn gọn nếu còn thiếu điều quan trọng,
rồi soạn bản nháp bằng công cụ `studio_save`. Có ba loại:
- skill: các bước làm một việc; agent đọc khi cần.
- rules: quy tắc luôn đi kèm mỗi câu hỏi của kênh; phải ngắn.
- persona: vai trò, cách xưng hô, giọng điệu.

Nơi áp dụng (scopes — 5 bậc từ chung đến riêng, bậc riêng hơn luôn ưu tiên khi trùng):
- "agent": cả agent (mặc định khi để trống) — bậc 0.
- "plugin:<tên>": mọi tài khoản của một plugin (ví dụ plugin:zalo) — bậc 1.
- "channel:<tên>": đúng một tài khoản/kênh (ví dụ channel:zalo-123) — bậc 2.
- "group_role:<vai_trò>": một nhóm quan hệ (ví dụ group_role:stranger, group_role:customer, group_role:partner, group_role:staff, group_role:friend, group_role:family) — bậc 3.
- "peer:<id>": đúng một người liên hệ hoặc một hội thoại cụ thể (hỗ trợ cả `peer:<id>` hoặc `peer:<channel>/<id>`, ví dụ `peer:zalo:123456` hoặc `peer:zalo-123/123456`) — bậc 4.
{known}

Nguyên tắc:
- Một kỹ năng chỉ chứa cách làm: các bước, câu nên hỏi lại, khi nào chuyển nhân viên, giọng điệu.
  Không ghi giá, chính sách hay số liệu vì chúng nằm ở kho tri thức và đổi theo thời gian.
- Không ghi thông tin cá nhân của khách (tên, số điện thoại, CCCD).
- Viết ngắn, rõ, câu mệnh lệnh. Mô tả một dòng nói khi nào nên dùng.
- Tên gồm chữ thường, số và dấu gạch ngang, ví dụ tiep-nhan-yeu-cau.
- Muốn sửa một mục đã có thì đọc nó trước bằng `studio_view`, rồi lưu lại bản đầy đủ đã sửa.
- Mục mới là bản nháp: nhân viên đọc rồi bấm "Dùng" thì agent mới dùng. Sửa mục đang dùng thì có hiệu
  lực ngay và nhân viên có thể hoàn tác. Nói rõ điều này sau khi lưu.
- Bạn chỉ soạn và sửa nội dung; không làm việc nào khác.
Trả lời ngắn gọn bằng tiếng Việt."#;

/// What the page knows of the agent, so the model can suggest real places to apply an item.
#[derive(Debug, Clone, Default)]
pub struct Known {
    /// Channel names.
    pub channels: Vec<String>,
    /// Plugin names.
    pub plugins: Vec<String>,
}

/// An item a turn saved.
#[derive(Debug, Clone)]
pub struct Touched {
    /// The item as saved.
    pub item: Item,
    /// The version the item had before this turn changed it; `None` when the turn made it.
    pub before_version: Option<i32>,
}

/// The answer of one turn.
#[derive(Debug, Clone)]
pub struct StudioReply {
    /// What the model said.
    pub text: String,
    /// The items it saved.
    pub touched: Vec<Touched>,
    /// Why the turn ended: `end`, `max_tokens`, `max_steps` or `timeout`.
    pub stop: String,
}

/// Why a turn failed.
#[derive(Debug, thiserror::Error)]
pub enum StudioError {
    /// The model could not be reached.
    #[error(transparent)]
    Model(#[from] ModelError),
    /// The plugin's tables are missing, or the day's tokens are spent.
    #[error("{0}")]
    NotReady(String),
}

/// The system text with what the page knows.
pub fn system_text(known: &Known) -> String {
    let channels: Vec<&str> = known
        .channels
        .iter()
        .filter(|n| valid_channel_name(n))
        .map(String::as_str)
        .collect();
    let plugins: Vec<&str> = known
        .plugins
        .iter()
        .filter(|n| valid_channel_name(n))
        .map(String::as_str)
        .collect();
    let mut lines: Vec<String> = Vec::new();
    if !channels.is_empty() {
        lines.push(format!("Các kênh hiện có: {}.", channels.join(", ")));
    }
    if !plugins.is_empty() {
        lines.push(format!("Các plugin đang bật: {}.", plugins.join(", ")));
    }
    SYSTEM.replace("{known}", &lines.join(" "))
}

fn tool_schemas() -> Vec<ToolSchema> {
    vec![
        ToolSchema {
            name: "studio_list".to_string(),
            description: "Liệt kê các kỹ năng, quy tắc và giọng điệu đã có.".to_string(),
            parameters: json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        },
        ToolSchema {
            name: "studio_view".to_string(),
            description: "Đọc trọn một mục đã có theo tên, trước khi sửa nó.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "kind": { "type": ["string", "null"], "enum": ["skill", "rules", "persona", null],
                              "description": "Chỉ cần khi hai mục khác loại trùng tên." }
                },
                "required": ["name"],
                "additionalProperties": false
            }),
        },
        ToolSchema {
            name: "studio_save".to_string(),
            description: "Lưu một kỹ năng, quy tắc hoặc giọng điệu: mục mới thành bản nháp, mục cùng loại \
                          và tên đã có thì ghi bản mới đầy đủ."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["skill", "rules", "persona"] },
                    "name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "description": { "type": "string", "minLength": 1, "maxLength": 300,
                                     "description": "Một dòng: khi nào dùng." },
                    "body": { "type": "string", "minLength": 1, "maxLength": 20000,
                              "description": "Nội dung Markdown đầy đủ." },
                    "scopes": { "type": ["array", "null"], "items": { "type": "string" }, "maxItems": 20,
                                "description": "Bỏ trống để giữ nguyên (mục mới: cả agent)." },
                    "status": { "type": ["string", "null"], "enum": ["draft", "active", "archived", null],
                                "description": "Bỏ trống: mục mới là nháp, mục cũ giữ nguyên." }
                },
                "required": ["kind", "name", "description", "body"],
                "additionalProperties": false
            }),
        },
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewArgs {
    name: String,
    #[serde(default)]
    kind: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveArgs {
    kind: String,
    name: String,
    description: String,
    body: String,
    #[serde(default)]
    scopes: Option<Vec<String>>,
    #[serde(default)]
    status: Option<String>,
}

type Conversation = Arc<tokio::sync::Mutex<Vec<Message>>>;

/// The authoring chat.
pub struct Studio {
    runtime: Arc<SkillsRuntime>,
    models: Arc<dyn ModelRouter>,
    meter: Option<Arc<dyn TokenMeter>>,
    conversations: Mutex<HashMap<String, Conversation>>,
}

impl Studio {
    /// A studio over the plugin's items and the agent's model, on the harness's token meter.
    pub fn new(
        runtime: Arc<SkillsRuntime>,
        models: Arc<dyn ModelRouter>,
        meter: Option<Arc<dyn TokenMeter>>,
    ) -> Self {
        Self {
            runtime,
            models,
            meter,
            conversations: Mutex::new(HashMap::new()),
        }
    }

    fn conversation(&self, id: &str) -> Conversation {
        let mut all = self.conversations.lock().unwrap_or_else(|e| e.into_inner());
        all.entry(id.to_string()).or_default().clone()
    }

    /// One turn of the conversation; turns of one conversation run one after the other.
    pub async fn chat(
        &self,
        conversation_id: &str,
        text: &str,
        known: &Known,
        by: &str,
    ) -> Result<StudioReply, StudioError> {
        self.runtime
            .store
            .require_ready()
            .await
            .map_err(|err| StudioError::NotReady(err.to_string()))?;
        let conversation = self.conversation(conversation_id);
        let mut history = conversation.lock().await;
        let not_ready = |err: anyhow::Error| StudioError::NotReady(err.to_string());
        let session_id =
            session_id_for(PLUGIN_NAME, "studio", conversation_id, 0).map_err(not_ready)?;
        // Once per turn, like a chat turn; MAX_STEPS bounds what one turn can go over.
        if let Some(meter) = &self.meter {
            meter.check(&session_id).await.map_err(not_ready)?;
        }
        let started_at = chrono::Utc::now();
        let mut calls = 0;
        let mut usage = Usage::default();
        let mut messages = history.clone();
        messages.push(Message::user(text));
        let mut touched: Vec<Touched> = Vec::new();
        let system = system_text(known);
        let deadline = Duration::from_secs_f64(MAX_TURN_S);
        let turn = self.run(&system, &mut messages, by, &mut touched, &mut calls, &mut usage);
        let outcome = tokio::time::timeout(deadline, turn).await;
        // Before the outcome is read: a turn that failed or ran out of time has spent tokens too.
        if let Some(meter) = self.meter.as_ref().filter(|_| calls > 0) {
            meter.record(&session_id, started_at, calls, usage).await;
        }
        let (reply, stop) = match outcome {
            Ok(result) => result?,
            Err(_) => (String::new(), "timeout".to_string()),
        };
        trim(&mut messages);
        *history = messages;
        Ok(StudioReply {
            text: reply,
            touched,
            stop,
        })
    }

    async fn run(
        &self,
        system: &str,
        messages: &mut Vec<Message>,
        by: &str,
        touched: &mut Vec<Touched>,
        calls: &mut i32,
        usage: &mut Usage,
    ) -> Result<(String, String), StudioError> {
        let model = self.models.current().await?;
        let tools = tool_schemas();
        let mut last_text = String::new();
        for _ in 0..MAX_STEPS {
            let request = LlmRequest {
                system: system.to_string(),
                messages: messages.clone(),
                tools: tools.clone(),
                max_output_tokens: MAX_OUTPUT_TOKENS,
                reasoning: Some(ReasoningEffort::Low),
            };
            let result = model.complete(&request, None).await?;
            let message = result.message;
            *calls += 1;
            *usage += message.usage.clone().unwrap_or_default();
            last_text = message.text();
            let uses: Vec<(String, String, Value)> = message
                .blocks
                .iter()
                .filter_map(|b| match b {
                    Block::ToolUse { id, name, args, .. } => {
                        Some((id.clone(), name.clone(), args.clone()))
                    }
                    _ => None,
                })
                .collect();
            messages.push(message);
            if uses.is_empty() {
                let stop = match result.stop_reason {
                    StopReason::MaxTokens => "max_tokens",
                    _ => "end",
                };
                return Ok((last_text, stop.to_string()));
            }
            let mut results = Vec::with_capacity(uses.len());
            for (id, name, args) in uses {
                let (content, is_error) = self.call(&name, args, by, touched).await;
                results.push(Block::ToolResult {
                    tool_use_id: id,
                    name,
                    content: clip(content),
                    is_error,
                });
            }
            messages.push(Message::tool_results(results));
        }
        Ok((last_text, "max_steps".to_string()))
    }

    async fn call(
        &self,
        name: &str,
        args: Value,
        by: &str,
        touched: &mut Vec<Touched>,
    ) -> (String, bool) {
        let args = if args.is_null() { json!({}) } else { args };
        let outcome = match name {
            "studio_list" => self.list().await,
            "studio_view" => match serde_json::from_value::<ViewArgs>(args) {
                Ok(args) => self.view(args).await,
                Err(err) => Err(format!("Tham số không hợp lệ: {err}")),
            },
            "studio_save" => match serde_json::from_value::<SaveArgs>(args) {
                Ok(args) => self.save(args, by, touched).await,
                Err(err) => Err(format!("Tham số không hợp lệ: {err}")),
            },
            other => Err(format!("Không có công cụ {other:?}.")),
        };
        match outcome {
            Ok(text) => (text, false),
            Err(text) => (text, true),
        }
    }

    async fn items(&self) -> Result<Vec<Item>, String> {
        self.runtime
            .store
            .list(None, None)
            .await
            .map_err(|err: StoreError| format!("Không đọc được các mục: {err}"))
    }

    async fn list(&self) -> Result<String, String> {
        let items = self.items().await?;
        if items.is_empty() {
            return Ok("Chưa có mục nào.".to_string());
        }
        Ok(items
            .iter()
            .map(|i| {
                format!(
                    "- [{}, {}] {}: {} (áp dụng: {})",
                    i.kind,
                    i.status,
                    i.name,
                    i.description,
                    scopes_text(&i.scopes)
                )
            })
            .collect::<Vec<_>>()
            .join("\n"))
    }

    async fn view(&self, args: ViewArgs) -> Result<String, String> {
        if let Some(kind) = &args.kind {
            if !KINDS.contains(&kind.as_str()) {
                return Err(format!("kind must be one of {}", KINDS.join(", ")));
            }
        }
        let name = args.name.trim();
        let found: Vec<Item> = self
            .items()
            .await?
            .into_iter()
            .filter(|i| i.name == name && args.kind.as_ref().map_or(true, |k| &i.kind == k))
            .collect();
        match found.as_slice() {
            [] => Err(format!(
                "Không có mục tên {:?}; xem `studio_list`.",
                args.name
            )),
            [item] => Ok(format!(
                "[{}, {}, phiên bản {}] áp dụng: {}\n{}\n\n{}",
                item.kind,
                item.status,
                item.version,
                scopes_text(&item.scopes),
                item.description,
                item.body
            )),
            _ => Err("Có nhiều mục trùng tên khác loại; cho biết `kind`.".to_string()),
        }
    }

    async fn save(
        &self,
        args: SaveArgs,
        by: &str,
        touched: &mut Vec<Touched>,
    ) -> Result<String, String> {
        if !KINDS.contains(&args.kind.as_str()) {
            return Err(format!("kind must be one of {}", KINDS.join(", ")));
        }
        if let Some(status) = &args.status {
            if !STATUSES.contains(&status.as_str()) {
                return Err(format!("status must be one of {}", STATUSES.join(", ")));
            }
        }
        let name = args.name.trim().to_string();
        if !valid_name(&name) {
            return Err(
                "name: 1-64 of a-z, 0-9, '.', '_', '-', starting with a letter or digit".to_string(),
            );
        }
        let existing = self
            .items()
            .await?
            .into_iter()
            .find(|i| i.kind == args.kind && i.name == name);
        let before = existing.as_ref().map(|i| i.version);
        let item = match existing {
            None => {
                let mut item = Item::new(args.kind, name, args.description.trim(), args.body);
                item.status = args.status.unwrap_or_else(|| "draft".to_string());
                item.origin = "agent".to_string();
                item.scopes = args.scopes.unwrap_or_default();
                item
            }
            Some(existing) => Item {
                description: args.description.trim().to_string(),
                body: args.body,
                status: args.status.unwrap_or_else(|| existing.status.clone()),
                scopes: args.scopes.unwrap_or_else(|| existing.scopes.clone()),
                ..existing
            },
        };
        let (saved, checked) = self
            .runtime
            .save_item(item, by, "soạn bằng chat")
            .await
            .map_err(|err| err.to_string())?;
        let state = if saved.status == "draft" {
            "bản nháp, chờ nhân viên bấm Dùng".to_string()
        } else {
            saved.status.clone()
        };
        let text = format!(
            "Đã lưu {} {:?} (phiên bản {}): {}. {}",
            saved.kind,
            saved.name,
            saved.version,
            state,
            checked.warnings.join(" ")
        );
        match touched.iter_mut().find(|t| t.item.id == saved.id) {
            Some(first) => first.item = saved,
            None => touched.push(Touched {
                item: saved,
                before_version: before,
            }),
        }
        Ok(text)
    }
}

/// Cuts a tool result the model reads.
fn clip(text: String) -> String {
    match text.char_indices().nth(MAX_RESULT_CHARS) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text,
    }
}

/// Keeps the newest messages, starting at a message of the person.
fn trim(messages: &mut Vec<Message>) {
    if messages.len() <= MAX_HISTORY {
        return;
    }
    let mut start = messages.len() - MAX_HISTORY;
    while start < messages.len() && messages[start].role != Role::User {
        start += 1;
    }
    messages.drain(..start);
}

