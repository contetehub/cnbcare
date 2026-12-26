//! Domain-grouped Zalo agent tools covering social, personal organization, and rich messaging
//! `zca-js@2.1.2` APIs:
//! - [`ZaloRemindersPollsNotesTool`] (`zalo_reminders_polls_notes`): 16 APIs in
//!   `reminders_notes_polls`.
//! - [`ZaloContactsFriendsLabelsTool`] (`zalo_contacts_friends_labels`): 26 APIs in
//!   `friends_contacts` + 18 APIs in `conversations_labels` (44 total).
//! - [`ZaloRichMessagingTool`] (`zalo_rich_messaging`): 17 APIs in `messaging` + 4 APIs in
//!   `stickers` + `deleteChat` (22 ops total).

use std::sync::Arc;

use agent_proto::{ToolContext, ToolHandler, ToolNetwork, ToolOutput, ToolSpecMeta};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::connectors::plugin::ConnectorsState;

use super::zalo_actions_core::{
    build_attachment_source_value, check_zalo_operator_caller, clean_opt_str, execute_zalo_action,
    parse_thread_type, req_str,
};

// ─────────────────────────────────────────────────────────────────────────────
// Local argument helpers
// ─────────────────────────────────────────────────────────────────────────────

fn req_i64(v: Option<i64>, field: &str) -> Result<i64, ToolOutput> {
    v.ok_or_else(|| ToolOutput::err(format!("Thiếu tham số số nguyên bắt buộc `{field}`.")))
}

fn req_bool(v: Option<bool>, field: &str) -> Result<bool, ToolOutput> {
    v.ok_or_else(|| ToolOutput::err(format!("Thiếu tham số boolean bắt buộc `{field}`.")))
}

fn clean_str_vec(list: Option<Vec<String>>) -> Vec<String> {
    list.unwrap_or_default()
        .into_iter()
        .filter_map(|s| clean_opt_str(Some(s)))
        .collect()
}

fn req_str_or_vec(
    single: Option<String>,
    list: Option<Vec<String>>,
    field: &str,
) -> Result<Value, ToolOutput> {
    let cleaned = clean_str_vec(list);
    if !cleaned.is_empty() {
        return Ok(json!(cleaned));
    }
    if let Some(one) = clean_opt_str(single) {
        return Ok(Value::String(one));
    }
    Err(ToolOutput::err(format!(
        "Thiếu tham số bắt buộc `{field}`."
    )))
}

fn value_to_opt_str(v: Option<Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) => clean_opt_str(Some(s)),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

fn req_id_str(v: Option<Value>, field: &str) -> Result<String, ToolOutput> {
    value_to_opt_str(v)
        .ok_or_else(|| ToolOutput::err(format!("Thiếu tham số định danh bắt buộc `{field}`.")))
}

fn parse_reminder_repeat(v: Option<Value>) -> Result<Option<i64>, ToolOutput> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => {
            let code = n.as_i64().ok_or_else(|| {
                ToolOutput::err("Tham số `repeat` phải là số nguyên (0=None, 1=Daily, 2=Weekly, 3=Monthly).")
            })?;
            if (0..=3).contains(&code) {
                Ok(Some(code))
            } else {
                Err(ToolOutput::err(
                    "Tham số `repeat` chỉ chấp nhận 0 (None), 1 (Daily), 2 (Weekly) hoặc 3 (Monthly).",
                ))
            }
        }
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "" => Ok(None),
            "0" | "none" => Ok(Some(0)),
            "1" | "daily" => Ok(Some(1)),
            "2" | "weekly" => Ok(Some(2)),
            "3" | "monthly" => Ok(Some(3)),
            other => Err(ToolOutput::err(format!(
                "Giá trị `repeat` không hợp lệ: `{other}` (chấp nhận 0..3 hoặc none/daily/weekly/monthly)."
            ))),
        },
        _ => Err(ToolOutput::err(
            "Tham số `repeat` phải là số nguyên (0..3) hoặc chuỗi (none/daily/weekly/monthly).",
        )),
    }
}

fn build_delete_chat_last_message(
    last_message: Option<Value>,
    owner_id: Option<String>,
    cli_msg_id: Option<Value>,
    global_msg_id: Option<Value>,
) -> Result<Value, ToolOutput> {
    if let Some(lm) = last_message {
        if lm.is_object() {
            return Ok(lm);
        }
        return Err(ToolOutput::err(
            "Tham số `last_message` phải là object `{ ownerId, cliMsgId, globalMsgId }`.",
        ));
    }
    let owner = req_str(owner_id, "owner_id")?;
    let cli = req_id_str(cli_msg_id, "cli_msg_id")?;
    let global = req_id_str(global_msg_id, "global_msg_id")?;
    Ok(json!({
        "ownerId": owner,
        "cliMsgId": cli,
        "globalMsgId": global,
    }))
}

// ─────────────────────────────────────────────────────────────────────────────
// 1. ZaloRemindersPollsNotesTool (`zalo_reminders_polls_notes`)
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Default, Deserialize)]
struct RemindersPollsNotesArgs {
    #[serde(default)]
    op: String,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    raw_args: Option<Vec<Value>>,

    // Common thread / group / conversation selectors
    #[serde(default)]
    thread_id: Option<String>,
    #[serde(default)]
    group_id: Option<String>,
    #[serde(default)]
    conversation_id: Option<String>,
    #[serde(default)]
    thread_type: Option<String>,
    #[serde(default)]
    is_group: Option<bool>,

    // Reminder & note fields
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    emoji: Option<String>,
    #[serde(default, alias = "startTime", alias = "start_time_ms")]
    start_time: Option<i64>,
    #[serde(default)]
    repeat: Option<Value>,
    #[serde(default, alias = "topicId")]
    topic_id: Option<String>,
    #[serde(default, alias = "reminderId")]
    reminder_id: Option<String>,
    #[serde(default, alias = "pinAct", alias = "pin")]
    pin_act: Option<bool>,

    // Pagination
    #[serde(default)]
    page: Option<i64>,
    #[serde(default)]
    count: Option<i64>,

    // Poll fields
    #[serde(default, alias = "pollId")]
    poll_id: Option<i64>,
    #[serde(default)]
    question: Option<String>,
    #[serde(default)]
    options: Option<Vec<Value>>,
    #[serde(default, alias = "pollOptions")]
    poll_options: Option<Vec<Value>>,
    #[serde(default, alias = "expiredTime", alias = "expired_time_ms")]
    expired_time: Option<i64>,
    #[serde(default, alias = "allowMultiChoices")]
    allow_multi_choices: Option<bool>,
    #[serde(default, alias = "allowAddNewOption")]
    allow_add_new_option: Option<bool>,
    #[serde(default, alias = "hideVotePreview")]
    hide_vote_preview: Option<bool>,
    #[serde(default, alias = "isAnonymous")]
    is_anonymous: Option<bool>,
    #[serde(default, alias = "optionId")]
    option_id: Option<i64>,
    #[serde(default, alias = "optionIds")]
    option_ids: Option<Vec<i64>>,
    #[serde(default, alias = "votedOptionIds")]
    voted_option_ids: Option<Vec<i64>>,
}

/// `zalo_reminders_polls_notes` tool handler covering all 16 `reminders_notes_polls` APIs.
pub struct ZaloRemindersPollsNotesTool {
    state: Arc<ConnectorsState>,
    spec: ToolSpecMeta,
}

impl ZaloRemindersPollsNotesTool {
    pub fn new(state: Arc<ConnectorsState>) -> Self {
        let spec = ToolSpecMeta {
            name: "zalo_reminders_polls_notes".to_string(),
            description: "Quản lý nhắc hẹn (reminder), ghi chú/bảng tin nhóm & bạn bè (note/board) và bình chọn (poll) trên Zalo qua zca-js@2.1.2 (16 API nhóm reminders_notes_polls). Hỗ trợ tham số thân thiện hoặc truyền thẳng `raw_args`.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "op": {
                        "type": "string",
                        "enum": [
                            "createReminder",
                            "editReminder",
                            "removeReminder",
                            "getReminder",
                            "getListReminder",
                            "getReminderResponses",
                            "createNote",
                            "editNote",
                            "getListBoard",
                            "getFriendBoardList",
                            "createPoll",
                            "getPollDetail",
                            "votePoll",
                            "addPollOptions",
                            "lockPoll",
                            "sharePoll"
                        ],
                        "description": "Tên hành động zca-js cần thực thi (cũng chấp nhận dạng snake_case như create_reminder, friend_board, create_poll...)."
                    },
                    "account_id": {
                        "type": "string",
                        "description": "Mã tài khoản Zalo cá nhân (tùy chọn)."
                    },
                    "thread_id": {
                        "type": "string",
                        "description": "Mã hội thoại (userId hoặc groupId). Dùng cho reminder, note, board, poll."
                    },
                    "group_id": {
                        "type": "string",
                        "description": "Mã nhóm Zalo (bí danh của thread_id cho createNote/editNote/getListBoard/createPoll)."
                    },
                    "conversation_id": {
                        "type": "string",
                        "description": "Mã hội thoại 1-1 cho getFriendBoardList (fallback từ thread_id)."
                    },
                    "thread_type": {
                        "type": "string",
                        "description": "Loại hội thoại: 'user' (0) hoặc 'group' (1). Bắt buộc là 'group' (hoặc is_group=true) khi thao tác trên nhóm từ Quick Connect."
                    },
                    "is_group": {
                        "type": "boolean",
                        "description": "true nếu hội thoại là nhóm (ThreadType.Group = 1)."
                    },
                    "title": {
                        "type": "string",
                        "description": "Tiêu đề nhắc hẹn hoặc nội dung ghi chú."
                    },
                    "emoji": {
                        "type": "string",
                        "description": "Biểu tượng emoji cho nhắc hẹn (tùy chọn)."
                    },
                    "start_time": {
                        "type": "integer",
                        "description": "Thời điểm nhắc hẹn (epoch milliseconds)."
                    },
                    "repeat": {
                        "description": "Chế độ lặp nhắc hẹn: 0/none, 1/daily, 2/weekly, 3/monthly."
                    },
                    "topic_id": {
                        "type": "string",
                        "description": "Mã topicId dùng khi sửa nhắc hẹn (editReminder) hoặc sửa ghi chú (editNote)."
                    },
                    "reminder_id": {
                        "type": "string",
                        "description": "Mã nhắc hẹn cho removeReminder, getReminder, getReminderResponses."
                    },
                    "pin_act": {
                        "type": "boolean",
                        "description": "Có ghim ghi chú lên bảng tin nhóm hay không (createNote/editNote)."
                    },
                    "page": {
                        "type": "integer",
                        "description": "Số trang phân trang (mặc định 1)."
                    },
                    "count": {
                        "type": "integer",
                        "description": "Số mục mỗi trang (mặc định 20)."
                    },
                    "poll_id": {
                        "type": "integer",
                        "description": "Mã cuộc bình chọn (getPollDetail, votePoll, addPollOptions, lockPoll, sharePoll)."
                    },
                    "question": {
                        "type": "string",
                        "description": "Câu hỏi của cuộc bình chọn (createPoll)."
                    },
                    "options": {
                        "type": "array",
                        "description": "Danh sách phương án: mảng chuỗi cho createPoll, hoặc mảng chuỗi / object { content, voted } cho addPollOptions."
                    },
                    "poll_options": {
                        "type": "array",
                        "description": "Danh sách phương án { content, voted } cho addPollOptions."
                    },
                    "expired_time": {
                        "type": "integer",
                        "description": "Thời điểm hết hạn bình chọn (epoch milliseconds, 0 = không giới hạn)."
                    },
                    "allow_multi_choices": {
                        "type": "boolean",
                        "description": "Cho phép chọn nhiều phương án (createPoll)."
                    },
                    "allow_add_new_option": {
                        "type": "boolean",
                        "description": "Cho phép thành viên thêm phương án mới (createPoll)."
                    },
                    "hide_vote_preview": {
                        "type": "boolean",
                        "description": "Ẩn kết quả trước khi bầu (createPoll)."
                    },
                    "is_anonymous": {
                        "type": "boolean",
                        "description": "Bình chọn ẩn danh (createPoll)."
                    },
                    "option_id": {
                        "type": "integer",
                        "description": "Mã một phương án để bầu (votePoll)."
                    },
                    "option_ids": {
                        "type": "array",
                        "items": { "type": "integer" },
                        "description": "Danh sách mã phương án để bầu (votePoll)."
                    },
                    "voted_option_ids": {
                        "type": "array",
                        "items": { "type": "integer" },
                        "description": "Danh sách mã phương án đã bầu trước đó khi gọi addPollOptions."
                    },
                    "raw_args": {
                        "type": "array",
                        "description": "Mảng đối số vị trí truyền thẳng cho hàm zca-js tương ứng (ghi đè tham số thân thiện)."
                    }
                },
                "required": ["op"]
            }),
            timeout_s: 30.0,
            max_result_chars: 24000,
            read_only: false,
            prompt_args: vec![],
            network: ToolNetwork::Internal,
        };
        Self { state, spec }
    }

    async fn call_inner(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolOutput> {
        let parsed: RemindersPollsNotesArgs = serde_json::from_value(args).map_err(|err| {
            ToolOutput::err(format!("Tham số zalo_reminders_polls_notes không hợp lệ: {err}"))
        })?;

        let op_raw = parsed.op.trim();
        if op_raw.is_empty() {
            return Err(ToolOutput::err("Thiếu tham số bắt buộc `op`."));
        }

        let thread_type = parse_thread_type(parsed.thread_type.as_deref(), parsed.is_group);
        let qc_tid = clean_opt_str(parsed.thread_id.clone())
            .or_else(|| clean_opt_str(parsed.group_id.clone()));
        let is_friend_board = matches!(
            op_raw,
            "friend_board" | "get_friend_board_list" | "getFriendBoardList"
        );
        let allow_qc_group = if thread_type == 1 && !is_friend_board {
            qc_tid.as_deref()
        } else {
            None
        };
        let _qc = check_zalo_operator_caller(&self.state, ctx, allow_qc_group).await?;

        let (action, proactive): (&'static str, bool) = match op_raw {
            "createReminder" | "create_reminder" => ("createReminder", true),
            "editReminder" | "edit_reminder" => ("editReminder", true),
            "removeReminder" | "remove_reminder" => ("removeReminder", false),
            "getReminder" | "get_reminder" => ("getReminder", false),
            "getListReminder" | "get_list_reminder" | "list_reminders" => ("getListReminder", false),
            "getReminderResponses" | "get_reminder_responses" | "reminder_responses" => {
                ("getReminderResponses", false)
            }
            "createNote" | "create_note" => ("createNote", true),
            "editNote" | "edit_note" => ("editNote", true),
            "getListBoard" | "get_list_board" | "list_board" => ("getListBoard", false),
            "getFriendBoardList" | "get_friend_board_list" | "friend_board" => {
                ("getFriendBoardList", false)
            }
            "createPoll" | "create_poll" => ("createPoll", true),
            "getPollDetail" | "get_poll_detail" | "get_poll" => ("getPollDetail", false),
            "votePoll" | "vote_poll" => ("votePoll", true),
            "addPollOptions" | "add_poll_options" => ("addPollOptions", true),
            "lockPoll" | "lock_poll" => ("lockPoll", false),
            "sharePoll" | "share_poll" => ("sharePoll", true),
            other => {
                return Err(ToolOutput::err(format!(
                    "Hành động `op` không được hỗ trợ trong zalo_reminders_polls_notes: `{other}`."
                )));
            }
        };

        let account_id = clean_opt_str(parsed.account_id);
        let zca_args = if let Some(raw) = parsed.raw_args {
            raw
        } else {
            match action {
                "createReminder" => {
                    let title = req_str(parsed.title, "title")?;
                    let tid = req_str(parsed.thread_id.or(parsed.group_id), "thread_id")?;
                    let mut opts = Map::new();
                    opts.insert("title".to_string(), Value::String(title));
                    if let Some(emoji) = clean_opt_str(parsed.emoji) {
                        opts.insert("emoji".to_string(), Value::String(emoji));
                    }
                    if let Some(ts) = parsed.start_time {
                        opts.insert("startTime".to_string(), json!(ts));
                    }
                    if let Some(rep) = parse_reminder_repeat(parsed.repeat)? {
                        opts.insert("repeat".to_string(), json!(rep));
                    }
                    vec![Value::Object(opts), Value::String(tid), json!(thread_type)]
                }
                "editReminder" => {
                    let title = req_str(parsed.title, "title")?;
                    let topic_id =
                        req_str(parsed.topic_id.or(parsed.reminder_id), "topic_id")?;
                    let tid = req_str(parsed.thread_id.or(parsed.group_id), "thread_id")?;
                    let mut opts = Map::new();
                    opts.insert("title".to_string(), Value::String(title));
                    opts.insert("topicId".to_string(), Value::String(topic_id));
                    if let Some(emoji) = clean_opt_str(parsed.emoji) {
                        opts.insert("emoji".to_string(), Value::String(emoji));
                    }
                    if let Some(ts) = parsed.start_time {
                        opts.insert("startTime".to_string(), json!(ts));
                    }
                    if let Some(rep) = parse_reminder_repeat(parsed.repeat)? {
                        opts.insert("repeat".to_string(), json!(rep));
                    }
                    vec![Value::Object(opts), Value::String(tid), json!(thread_type)]
                }
                "removeReminder" => {
                    let reminder_id =
                        req_str(parsed.reminder_id.or(parsed.topic_id), "reminder_id")?;
                    let tid = req_str(parsed.thread_id.or(parsed.group_id), "thread_id")?;
                    vec![
                        Value::String(reminder_id),
                        Value::String(tid),
                        json!(thread_type),
                    ]
                }
                "getReminder" | "getReminderResponses" => {
                    let reminder_id =
                        req_str(parsed.reminder_id.or(parsed.topic_id), "reminder_id")?;
                    vec![Value::String(reminder_id)]
                }
                "getListReminder" => {
                    let tid = req_str(parsed.thread_id.or(parsed.group_id), "thread_id")?;
                    let mut opts = Map::new();
                    opts.insert("page".to_string(), json!(parsed.page.unwrap_or(1)));
                    opts.insert("count".to_string(), json!(parsed.count.unwrap_or(20)));
                    vec![Value::Object(opts), Value::String(tid), json!(thread_type)]
                }
                "createNote" => {
                    let title = req_str(parsed.title, "title")?;
                    let gid = req_str(parsed.group_id.or(parsed.thread_id), "group_id")?;
                    let mut opts = Map::new();
                    opts.insert("title".to_string(), Value::String(title));
                    if let Some(pin) = parsed.pin_act {
                        opts.insert("pinAct".to_string(), json!(pin));
                    }
                    vec![Value::Object(opts), Value::String(gid)]
                }
                "editNote" => {
                    let title = req_str(parsed.title, "title")?;
                    let topic_id = req_str(parsed.topic_id, "topic_id")?;
                    let gid = req_str(parsed.group_id.or(parsed.thread_id), "group_id")?;
                    let mut opts = Map::new();
                    opts.insert("title".to_string(), Value::String(title));
                    opts.insert("topicId".to_string(), Value::String(topic_id));
                    if let Some(pin) = parsed.pin_act {
                        opts.insert("pinAct".to_string(), json!(pin));
                    }
                    vec![Value::Object(opts), Value::String(gid)]
                }
                "getListBoard" => {
                    let gid = req_str(parsed.group_id.or(parsed.thread_id), "group_id")?;
                    let mut opts = Map::new();
                    opts.insert("page".to_string(), json!(parsed.page.unwrap_or(1)));
                    opts.insert("count".to_string(), json!(parsed.count.unwrap_or(20)));
                    vec![Value::Object(opts), Value::String(gid)]
                }
                "getFriendBoardList" => {
                    let conv_id = req_str(
                        parsed.conversation_id.or(parsed.thread_id),
                        "conversation_id",
                    )?;
                    vec![Value::String(conv_id)]
                }
                "createPoll" => {
                    let question = req_str(parsed.question.or(parsed.title), "question")?;
                    let gid = req_str(parsed.group_id.or(parsed.thread_id), "group_id")?;
                    let raw_opts = parsed.options.unwrap_or_default();
                    let mut str_opts = Vec::with_capacity(raw_opts.len());
                    for item in raw_opts {
                        match item {
                            Value::String(s) => {
                                if let Some(clean) = clean_opt_str(Some(s)) {
                                    str_opts.push(clean);
                                }
                            }
                            Value::Object(map) => {
                                if let Some(c) = map
                                    .get("content")
                                    .and_then(Value::as_str)
                                    .and_then(|s| clean_opt_str(Some(s.to_string())))
                                {
                                    str_opts.push(c);
                                }
                            }
                            _ => {}
                        }
                    }
                    if str_opts.is_empty() {
                        return Err(ToolOutput::err(
                            "Thiếu tham số bắt buộc `options` (danh sách phương án bình chọn).",
                        ));
                    }
                    let mut opts = Map::new();
                    opts.insert("question".to_string(), Value::String(question));
                    opts.insert("options".to_string(), json!(str_opts));
                    if let Some(exp) = parsed.expired_time {
                        opts.insert("expiredTime".to_string(), json!(exp));
                    }
                    if let Some(v) = parsed.allow_multi_choices {
                        opts.insert("allowMultiChoices".to_string(), json!(v));
                    }
                    if let Some(v) = parsed.allow_add_new_option {
                        opts.insert("allowAddNewOption".to_string(), json!(v));
                    }
                    if let Some(v) = parsed.hide_vote_preview {
                        opts.insert("hideVotePreview".to_string(), json!(v));
                    }
                    if let Some(v) = parsed.is_anonymous {
                        opts.insert("isAnonymous".to_string(), json!(v));
                    }
                    vec![Value::Object(opts), Value::String(gid)]
                }
                "getPollDetail" | "lockPoll" | "sharePoll" => {
                    let poll_id = req_i64(parsed.poll_id, "poll_id")?;
                    vec![json!(poll_id)]
                }
                "votePoll" => {
                    let poll_id = req_i64(parsed.poll_id, "poll_id")?;
                    let option_ids = match parsed.option_ids {
                        Some(ids) if !ids.is_empty() => ids,
                        _ => vec![req_i64(parsed.option_id, "option_ids")?],
                    };
                    vec![json!(poll_id), json!(option_ids)]
                }
                "addPollOptions" => {
                    let poll_id = req_i64(parsed.poll_id, "poll_id")?;
                    let raw_items = parsed
                        .poll_options
                        .or(parsed.options)
                        .unwrap_or_default();
                    let mut built_options = Vec::with_capacity(raw_items.len());
                    for item in raw_items {
                        match item {
                            Value::String(s) => {
                                if let Some(content) = clean_opt_str(Some(s)) {
                                    built_options.push(json!({
                                        "voted": false,
                                        "content": content,
                                    }));
                                }
                            }
                            Value::Object(map) => {
                                let content = map
                                    .get("content")
                                    .and_then(Value::as_str)
                                    .and_then(|s| clean_opt_str(Some(s.to_string())))
                                    .ok_or_else(|| {
                                        ToolOutput::err(
                                            "Mỗi phần tử trong `options` của addPollOptions phải có trường `content` không rỗng.",
                                        )
                                    })?;
                                let voted = map
                                    .get("voted")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                built_options.push(json!({
                                    "voted": voted,
                                    "content": content,
                                }));
                            }
                            _ => {
                                return Err(ToolOutput::err(
                                    "Mỗi phần tử trong `options` của addPollOptions phải là chuỗi hoặc object `{ content, voted? }`.",
                                ));
                            }
                        }
                    }
                    if built_options.is_empty() {
                        return Err(ToolOutput::err(
                            "Thiếu tham số bắt buộc `options` (hoặc `poll_options`) cho addPollOptions.",
                        ));
                    }
                    let voted_ids = parsed.voted_option_ids.unwrap_or_default();
                    vec![json!({
                        "pollId": poll_id,
                        "options": built_options,
                        "votedOptionIds": voted_ids,
                    })]
                }
                _ => unreachable!(),
            }
        };

        Ok(execute_zalo_action(&self.state, account_id.as_deref(), action, zca_args, proactive).await)
    }
}

#[async_trait]
impl ToolHandler for ZaloRemindersPollsNotesTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        self.call_inner(args, ctx)
            .await
            .unwrap_or_else(|err_out| err_out)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. ZaloContactsFriendsLabelsTool (`zalo_contacts_friends_labels`)
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Default, Deserialize)]
struct ContactsFriendsLabelsArgs {
    #[serde(default)]
    op: String,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    raw_args: Option<Vec<Value>>,

    // Friends & contacts parameters
    #[serde(default)]
    count: Option<i64>,
    #[serde(default)]
    page: Option<i64>,
    #[serde(default, alias = "avatarSize")]
    avatar_size: Option<i64>,
    #[serde(default, alias = "userId")]
    user_id: Option<String>,
    #[serde(default, alias = "userIds")]
    user_ids: Option<Vec<String>>,
    #[serde(default, alias = "friendId")]
    friend_id: Option<String>,
    #[serde(default, alias = "friendIds")]
    friend_ids: Option<Vec<String>>,
    #[serde(default)]
    uid: Option<String>,
    #[serde(default, alias = "phoneNumber", alias = "phone")]
    phone_number: Option<String>,
    #[serde(default, alias = "phoneNumbers", alias = "phones")]
    phone_numbers: Option<Vec<String>>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    alias: Option<String>,
    #[serde(default, alias = "msg")]
    message: Option<String>,
    #[serde(default, alias = "isBlockFeed")]
    is_block_feed: Option<bool>,

    // Labels & conversation state parameters
    #[serde(default, alias = "labelData")]
    label_data: Option<Vec<Value>>,
    #[serde(default)]
    version: Option<i64>,
    #[serde(default)]
    payload: Option<Value>,
    #[serde(default, alias = "threadId")]
    thread_id: Option<String>,
    #[serde(default, alias = "threadIds")]
    thread_ids: Option<Vec<String>>,
    #[serde(default)]
    thread_type: Option<String>,
    #[serde(default)]
    is_group: Option<bool>,
    #[serde(default)]
    pinned: Option<bool>,
    #[serde(default, alias = "duration")]
    mute_duration: Option<Value>,
    #[serde(default, alias = "action")]
    mute_action: Option<i64>,
    #[serde(default)]
    muted: Option<bool>,
    #[serde(default, alias = "isArchived", alias = "archived")]
    is_archived: Option<bool>,
    #[serde(default)]
    conversations: Option<Vec<Value>>,
    #[serde(default)]
    ttl: Option<i64>,
    #[serde(default)]
    hidden: Option<bool>,
    #[serde(default)]
    pin: Option<String>,

    // deleteChat lastMessage fields
    #[serde(default, alias = "lastMessage")]
    last_message: Option<Value>,
    #[serde(default, alias = "ownerId")]
    owner_id: Option<String>,
    #[serde(default, alias = "cliMsgId")]
    cli_msg_id: Option<Value>,
    #[serde(default, alias = "globalMsgId", alias = "msg_id", alias = "msgId")]
    global_msg_id: Option<Value>,
}

/// `zalo_contacts_friends_labels` tool handler covering all 26 `friends_contacts` APIs
/// and all 18 `conversations_labels` APIs (44 APIs total).
pub struct ZaloContactsFriendsLabelsTool {
    state: Arc<ConnectorsState>,
    spec: ToolSpecMeta,
}

impl ZaloContactsFriendsLabelsTool {
    pub fn new(state: Arc<ConnectorsState>) -> Self {
        let spec = ToolSpecMeta {
            name: "zalo_contacts_friends_labels".to_string(),
            description: "Quản lý danh bạ, bạn bè, lời mời kết bạn, chặn người dùng (26 API nhóm friends_contacts) và nhãn phân loại, ghim, tắt thông báo, lưu trữ, tự xóa, ẩn hội thoại, xóa hội thoại (18 API nhóm conversations_labels) qua zca-js@2.1.2. Hỗ trợ tham số thân thiện hoặc `raw_args`.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "op": {
                        "type": "string",
                        "enum": [
                            "getAllFriends",
                            "getCloseFriends",
                            "getFriendOnlines",
                            "lastOnline",
                            "findUser",
                            "findUserByUsername",
                            "getMultiUsersByPhones",
                            "getUserInfo",
                            "getAvatarUrlProfile",
                            "getFullAvatar",
                            "getQR",
                            "getRelatedFriendGroup",
                            "getAliasList",
                            "changeFriendAlias",
                            "removeFriendAlias",
                            "sendFriendRequest",
                            "acceptFriendRequest",
                            "rejectFriendRequest",
                            "undoFriendRequest",
                            "getSentFriendRequest",
                            "getFriendRequestStatus",
                            "getFriendRecommendations",
                            "removeFriend",
                            "blockUser",
                            "unblockUser",
                            "blockViewFeed",
                            "getLabels",
                            "updateLabels",
                            "getUnreadMark",
                            "addUnreadMark",
                            "removeUnreadMark",
                            "getPinConversations",
                            "setPinnedConversations",
                            "getMute",
                            "setMute",
                            "getArchivedChatList",
                            "updateArchivedChatList",
                            "getAutoDeleteChat",
                            "updateAutoDeleteChat",
                            "getHiddenConversations",
                            "setHiddenConversations",
                            "updateHiddenConversPin",
                            "resetHiddenConversPin",
                            "deleteChat"
                        ],
                        "description": "Tên hành động zca-js thuộc nhóm friends_contacts (26 hàm) hoặc conversations_labels (18 hàm)."
                    },
                    "account_id": {
                        "type": "string",
                        "description": "Mã tài khoản Zalo cá nhân (tùy chọn)."
                    },
                    "count": { "type": "integer", "description": "Số bản ghi trả về (getAllFriends, getAliasList)." },
                    "page": { "type": "integer", "description": "Trang phân trang (getAllFriends, getAliasList)." },
                    "avatar_size": { "type": "integer", "description": "Kích thước ảnh đại diện (120 = Small, 240 = Large)." },
                    "user_id": { "type": "string", "description": "Mã userId Zalo." },
                    "user_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Danh sách userId (getUserInfo, getQR...)."
                    },
                    "friend_id": { "type": "string", "description": "Mã friendId Zalo." },
                    "friend_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Danh sách friendId (getAvatarUrlProfile, getRelatedFriendGroup...)."
                    },
                    "uid": { "type": "string", "description": "Mã người dùng (bí danh của user_id cho lastOnline)." },
                    "phone_number": { "type": "string", "description": "Số điện thoại tra cứu (findUser, getMultiUsersByPhones)." },
                    "phone_numbers": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Danh sách số điện thoại tra cứu (getMultiUsersByPhones)."
                    },
                    "username": { "type": "string", "description": "Username Zalo (findUserByUsername)." },
                    "alias": { "type": "string", "description": "Tên gợi nhớ mới cho bạn bè (changeFriendAlias)." },
                    "message": { "type": "string", "description": "Lời chào khi gửi lời mời kết bạn (sendFriendRequest)." },
                    "is_block_feed": { "type": "boolean", "description": "true để chặn xem nhật ký, false để bỏ chặn (blockViewFeed)." },
                    "label_data": {
                        "type": "array",
                        "description": "Mảng LabelData dùng cho updateLabels."
                    },
                    "version": { "type": "integer", "description": "Phiên bản nhãn hiện tại dùng cho updateLabels." },
                    "payload": {
                        "type": "object",
                        "description": "Object payload `{ labelData, version }` cho updateLabels."
                    },
                    "thread_id": { "type": "string", "description": "Mã hội thoại (userId hoặc groupId)." },
                    "thread_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Danh sách mã hội thoại (setPinnedConversations, setHiddenConversations, updateArchivedChatList)."
                    },
                    "thread_type": { "type": "string", "description": "'user' (0) hoặc 'group' (1)." },
                    "is_group": { "type": "boolean", "description": "true nếu là hội thoại nhóm." },
                    "pinned": { "type": "boolean", "description": "true để ghim, false để bỏ ghim (setPinnedConversations)." },
                    "mute_duration": {
                        "description": "Thời lượng tắt thông báo: 3600 (1h), 14400 (4h), -1 (mãi mãi), số giây, hoặc 'until8AM'."
                    },
                    "mute_action": {
                        "type": "integer",
                        "description": "1 = MUTE, 3 = UNMUTE (setMute)."
                    },
                    "muted": {
                        "type": "boolean",
                        "description": "Tiện ích thay cho mute_action: true => 1 (MUTE), false => 3 (UNMUTE)."
                    },
                    "is_archived": { "type": "boolean", "description": "true để lưu trữ, false để bỏ lưu trữ (updateArchivedChatList)." },
                    "conversations": {
                        "type": "array",
                        "description": "Danh sách `{ id, type }` cho updateArchivedChatList."
                    },
                    "ttl": {
                        "type": "integer",
                        "description": "Thời gian tự xóa tin nhắn (ms): 0 (tắt), 86400000 (1 ngày), 604800000 (7 ngày), 1209600000 (14 ngày)."
                    },
                    "hidden": { "type": "boolean", "description": "true để ẩn, false để hiện hội thoại (setHiddenConversations)." },
                    "pin": { "type": "string", "description": "Mã PIN hội thoại ẩn (updateHiddenConversPin)." },
                    "last_message": {
                        "type": "object",
                        "description": "Object `{ ownerId, cliMsgId, globalMsgId }` cho deleteChat."
                    },
                    "owner_id": { "type": "string", "description": "ownerId tin nhắn cuối cho deleteChat." },
                    "cli_msg_id": { "description": "cliMsgId tin nhắn cuối cho deleteChat." },
                    "global_msg_id": { "description": "globalMsgId tin nhắn cuối cho deleteChat." },
                    "raw_args": {
                        "type": "array",
                        "description": "Mảng đối số vị trí truyền thẳng cho hàm zca-js tương ứng."
                    }
                },
                "required": ["op"]
            }),
            timeout_s: 30.0,
            max_result_chars: 24000,
            read_only: false,
            prompt_args: vec![],
            network: ToolNetwork::Internal,
        };
        Self { state, spec }
    }

    async fn call_inner(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolOutput> {
        let _qc = check_zalo_operator_caller(&self.state, ctx, None).await?;

        let parsed: ContactsFriendsLabelsArgs = serde_json::from_value(args).map_err(|err| {
            ToolOutput::err(format!(
                "Tham số zalo_contacts_friends_labels không hợp lệ: {err}"
            ))
        })?;

        let op_raw = parsed.op.trim();
        if op_raw.is_empty() {
            return Err(ToolOutput::err("Thiếu tham số bắt buộc `op`."));
        }

        let (action, proactive): (&'static str, bool) = match op_raw {
            // friends_contacts (26)
            "getAllFriends" | "get_all_friends" => ("getAllFriends", false),
            "getCloseFriends" | "get_close_friends" => ("getCloseFriends", false),
            "getFriendOnlines" | "get_friend_onlines" => ("getFriendOnlines", false),
            "lastOnline" | "last_online" => ("lastOnline", false),
            "findUser" | "find_user" => ("findUser", false),
            "findUserByUsername" | "find_user_by_username" => ("findUserByUsername", false),
            "getMultiUsersByPhones" | "get_multi_users_by_phones" => {
                ("getMultiUsersByPhones", false)
            }
            "getUserInfo" | "get_user_info" => ("getUserInfo", false),
            "getAvatarUrlProfile" | "get_avatar_url_profile" => ("getAvatarUrlProfile", false),
            "getFullAvatar" | "get_full_avatar" => ("getFullAvatar", false),
            "getQR" | "get_qr" => ("getQR", false),
            "getRelatedFriendGroup" | "get_related_friend_group" => {
                ("getRelatedFriendGroup", false)
            }
            "getAliasList" | "get_alias_list" => ("getAliasList", false),
            "changeFriendAlias" | "change_friend_alias" => ("changeFriendAlias", false),
            "removeFriendAlias" | "remove_friend_alias" => ("removeFriendAlias", false),
            "sendFriendRequest" | "send_friend_request" => ("sendFriendRequest", true),
            "acceptFriendRequest" | "accept_friend_request" => ("acceptFriendRequest", false),
            "rejectFriendRequest" | "reject_friend_request" => ("rejectFriendRequest", false),
            "undoFriendRequest" | "undo_friend_request" => ("undoFriendRequest", false),
            "getSentFriendRequest" | "get_sent_friend_request" => ("getSentFriendRequest", false),
            "getFriendRequestStatus" | "get_friend_request_status" => {
                ("getFriendRequestStatus", false)
            }
            "getFriendRecommendations" | "get_friend_recommendations" => {
                ("getFriendRecommendations", false)
            }
            "removeFriend" | "remove_friend" => ("removeFriend", false),
            "blockUser" | "block_user" => ("blockUser", false),
            "unblockUser" | "unblock_user" => ("unblockUser", false),
            "blockViewFeed" | "block_view_feed" => ("blockViewFeed", false),

            // conversations_labels (18)
            "getLabels" | "get_labels" => ("getLabels", false),
            "updateLabels" | "update_labels" => ("updateLabels", false),
            "getUnreadMark" | "get_unread_mark" => ("getUnreadMark", false),
            "addUnreadMark" | "add_unread_mark" => ("addUnreadMark", false),
            "removeUnreadMark" | "remove_unread_mark" => ("removeUnreadMark", false),
            "getPinConversations" | "get_pin_conversations" => ("getPinConversations", false),
            "setPinnedConversations" | "set_pinned_conversations" => {
                ("setPinnedConversations", false)
            }
            "getMute" | "get_mute" => ("getMute", false),
            "setMute" | "set_mute" => ("setMute", false),
            "getArchivedChatList" | "get_archived_chat_list" => ("getArchivedChatList", false),
            "updateArchivedChatList" | "update_archived_chat_list" => {
                ("updateArchivedChatList", false)
            }
            "getAutoDeleteChat" | "get_auto_delete_chat" => ("getAutoDeleteChat", false),
            "updateAutoDeleteChat" | "update_auto_delete_chat" => ("updateAutoDeleteChat", false),
            "getHiddenConversations" | "get_hidden_conversations" => {
                ("getHiddenConversations", false)
            }
            "setHiddenConversations" | "set_hidden_conversations" => {
                ("setHiddenConversations", false)
            }
            "updateHiddenConversPin" | "update_hidden_convers_pin" => {
                ("updateHiddenConversPin", false)
            }
            "resetHiddenConversPin" | "reset_hidden_convers_pin" => {
                ("resetHiddenConversPin", false)
            }
            "deleteChat" | "delete_chat" => ("deleteChat", false),

            other => {
                return Err(ToolOutput::err(format!(
                    "Hành động `op` không được hỗ trợ trong zalo_contacts_friends_labels: `{other}`."
                )));
            }
        };

        let account_id = clean_opt_str(parsed.account_id);
        let thread_type = parse_thread_type(parsed.thread_type.as_deref(), parsed.is_group);

        let zca_args = if let Some(raw) = parsed.raw_args {
            raw
        } else {
            match action {
                // Zero-arg APIs
                "getCloseFriends"
                | "getFriendOnlines"
                | "getSentFriendRequest"
                | "getFriendRecommendations"
                | "getLabels"
                | "getUnreadMark"
                | "getPinConversations"
                | "getMute"
                | "getArchivedChatList"
                | "getAutoDeleteChat"
                | "getHiddenConversations"
                | "resetHiddenConversPin" => vec![],

                // friends_contacts
                "getAllFriends" => {
                    if let Some(av) = parsed.avatar_size {
                        vec![
                            json!(parsed.count.unwrap_or(20000)),
                            json!(parsed.page.unwrap_or(1)),
                            json!(av),
                        ]
                    } else if let Some(page) = parsed.page {
                        vec![json!(parsed.count.unwrap_or(20000)), json!(page)]
                    } else if let Some(count) = parsed.count {
                        vec![json!(count)]
                    } else {
                        vec![]
                    }
                }
                "lastOnline" => {
                    let uid = req_str(
                        parsed.uid.or(parsed.user_id).or(parsed.friend_id),
                        "uid",
                    )?;
                    vec![Value::String(uid)]
                }
                "findUser" => {
                    let phone = req_str(parsed.phone_number, "phone_number")?;
                    let mut out = vec![Value::String(phone)];
                    if let Some(av) = parsed.avatar_size {
                        out.push(json!(av));
                    }
                    out
                }
                "findUserByUsername" => {
                    let username = req_str(parsed.username, "username")?;
                    let mut out = vec![Value::String(username)];
                    if let Some(av) = parsed.avatar_size {
                        out.push(json!(av));
                    }
                    out
                }
                "getMultiUsersByPhones" => {
                    let phones = req_str_or_vec(
                        parsed.phone_number,
                        parsed.phone_numbers,
                        "phone_numbers",
                    )?;
                    let mut out = vec![phones];
                    if let Some(av) = parsed.avatar_size {
                        out.push(json!(av));
                    }
                    out
                }
                "getUserInfo" => {
                    let target = req_str_or_vec(
                        parsed.user_id.or(parsed.friend_id).or(parsed.uid),
                        parsed.user_ids.or(parsed.friend_ids),
                        "user_id",
                    )?;
                    let mut out = vec![target];
                    if let Some(av) = parsed.avatar_size {
                        out.push(json!(av));
                    }
                    out
                }
                "getAvatarUrlProfile" => {
                    let target = req_str_or_vec(
                        parsed.friend_id.or(parsed.user_id).or(parsed.uid),
                        parsed.friend_ids.or(parsed.user_ids),
                        "friend_ids",
                    )?;
                    let mut out = vec![target];
                    if let Some(av) = parsed.avatar_size {
                        out.push(json!(av));
                    }
                    out
                }
                "getFullAvatar" => {
                    let fid = req_str(
                        parsed.friend_id.or(parsed.user_id).or(parsed.uid),
                        "friend_id",
                    )?;
                    vec![Value::String(fid)]
                }
                "getQR" => {
                    let target = req_str_or_vec(
                        parsed.user_id.or(parsed.friend_id).or(parsed.uid),
                        parsed.user_ids.or(parsed.friend_ids),
                        "user_id",
                    )?;
                    vec![target]
                }
                "getRelatedFriendGroup" => {
                    let target = req_str_or_vec(
                        parsed.friend_id.or(parsed.user_id).or(parsed.uid),
                        parsed.friend_ids.or(parsed.user_ids),
                        "friend_id",
                    )?;
                    vec![target]
                }
                "getAliasList" => {
                    if let Some(page) = parsed.page {
                        vec![json!(parsed.count.unwrap_or(100)), json!(page)]
                    } else if let Some(count) = parsed.count {
                        vec![json!(count)]
                    } else {
                        vec![]
                    }
                }
                "changeFriendAlias" => {
                    // (alias: string, friendId: string)
                    let alias = req_str(parsed.alias, "alias")?;
                    let fid = req_str(
                        parsed.friend_id.or(parsed.user_id).or(parsed.uid),
                        "friend_id",
                    )?;
                    vec![Value::String(alias), Value::String(fid)]
                }
                "removeFriendAlias"
                | "acceptFriendRequest"
                | "rejectFriendRequest"
                | "undoFriendRequest"
                | "getFriendRequestStatus"
                | "removeFriend" => {
                    let fid = req_str(
                        parsed.friend_id.or(parsed.user_id).or(parsed.uid),
                        "friend_id",
                    )?;
                    vec![Value::String(fid)]
                }
                "sendFriendRequest" => {
                    // (msg: string, userId: string)
                    let msg = req_str(parsed.message, "message")?;
                    let uid = req_str(
                        parsed.user_id.or(parsed.friend_id).or(parsed.uid),
                        "user_id",
                    )?;
                    vec![Value::String(msg), Value::String(uid)]
                }
                "blockUser" | "unblockUser" => {
                    let uid = req_str(
                        parsed.user_id.or(parsed.friend_id).or(parsed.uid),
                        "user_id",
                    )?;
                    vec![Value::String(uid)]
                }
                "blockViewFeed" => {
                    // (isBlockFeed: boolean, userId: string)
                    let is_block = req_bool(parsed.is_block_feed, "is_block_feed")?;
                    let uid = req_str(
                        parsed.user_id.or(parsed.friend_id).or(parsed.uid),
                        "user_id",
                    )?;
                    vec![json!(is_block), Value::String(uid)]
                }

                // conversations_labels
                "updateLabels" => {
                    if let Some(payload) = parsed.payload {
                        if !payload.is_object() {
                            return Err(ToolOutput::err(
                                "Tham số `payload` cho updateLabels phải là object `{ labelData, version }`.",
                            ));
                        }
                        vec![payload]
                    } else {
                        let label_data = parsed.label_data.ok_or_else(|| {
                            ToolOutput::err(
                                "Thiếu tham số bắt buộc `label_data` (hoặc `payload`) cho updateLabels.",
                            )
                        })?;
                        let version = req_i64(parsed.version, "version")?;
                        vec![json!({
                            "labelData": label_data,
                            "version": version,
                        })]
                    }
                }
                "addUnreadMark" | "removeUnreadMark" => {
                    let tid = req_str(parsed.thread_id, "thread_id")?;
                    vec![Value::String(tid), json!(thread_type)]
                }
                "setPinnedConversations" => {
                    // (pinned: boolean, threadId: string | string[], type?: ThreadType)
                    let pinned = req_bool(parsed.pinned, "pinned")?;
                    let target =
                        req_str_or_vec(parsed.thread_id, parsed.thread_ids, "thread_id")?;
                    vec![json!(pinned), target, json!(thread_type)]
                }
                "setMute" => {
                    // (params: { duration?: MuteDuration | number; action?: MuteAction } | undefined, threadID: string, type?: ThreadType)
                    let tid = req_str(parsed.thread_id, "thread_id")?;
                    let mut params = Map::new();
                    if let Some(dur) = parsed.mute_duration {
                        if !dur.is_null() {
                            params.insert("duration".to_string(), dur);
                        }
                    }
                    if let Some(act) = parsed.mute_action {
                        params.insert("action".to_string(), json!(act));
                    } else if let Some(muted) = parsed.muted {
                        params.insert("action".to_string(), json!(if muted { 1 } else { 3 }));
                    }
                    vec![Value::Object(params), Value::String(tid), json!(thread_type)]
                }
                "updateArchivedChatList" => {
                    // (isArchived: boolean, conversations: { id: string; type: ThreadType } | { id: string; type: ThreadType }[])
                    let is_archived = req_bool(parsed.is_archived, "is_archived")?;
                    let conversations_val = match parsed.conversations {
                        Some(convs) if !convs.is_empty() => Value::Array(convs),
                        _ => {
                            let ids = clean_str_vec(parsed.thread_ids);
                            if !ids.is_empty() {
                                Value::Array(
                                    ids.into_iter()
                                        .map(|id| json!({ "id": id, "type": thread_type }))
                                        .collect(),
                                )
                            } else {
                                let tid = req_str(parsed.thread_id, "conversations")?;
                                json!({ "id": tid, "type": thread_type })
                            }
                        }
                    };
                    vec![json!(is_archived), conversations_val]
                }
                "updateAutoDeleteChat" => {
                    // (ttl: ChatTTL, threadId: string, type?: ThreadType)
                    let ttl = req_i64(parsed.ttl, "ttl")?;
                    let tid = req_str(parsed.thread_id, "thread_id")?;
                    vec![json!(ttl), Value::String(tid), json!(thread_type)]
                }
                "setHiddenConversations" => {
                    // (hidden: boolean, threadId: string | string[], type?: ThreadType)
                    let hidden = req_bool(parsed.hidden, "hidden")?;
                    let target =
                        req_str_or_vec(parsed.thread_id, parsed.thread_ids, "thread_id")?;
                    vec![json!(hidden), target, json!(thread_type)]
                }
                "updateHiddenConversPin" => {
                    let pin = req_str(parsed.pin, "pin")?;
                    vec![Value::String(pin)]
                }
                "deleteChat" => {
                    // (lastMessage: { ownerId, cliMsgId, globalMsgId }, threadId: string, type?: ThreadType)
                    let last_msg = build_delete_chat_last_message(
                        parsed.last_message,
                        parsed.owner_id,
                        parsed.cli_msg_id,
                        parsed.global_msg_id,
                    )?;
                    let tid = req_str(parsed.thread_id, "thread_id")?;
                    vec![last_msg, Value::String(tid), json!(thread_type)]
                }
                _ => unreachable!(),
            }
        };

        Ok(execute_zalo_action(&self.state, account_id.as_deref(), action, zca_args, proactive).await)
    }
}

#[async_trait]
impl ToolHandler for ZaloContactsFriendsLabelsTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        self.call_inner(args, ctx)
            .await
            .unwrap_or_else(|err_out| err_out)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. ZaloRichMessagingTool (`zalo_rich_messaging`)
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Default, Deserialize)]
struct RichAttachmentInput {
    #[serde(default)]
    filename: String,
    #[serde(default, alias = "data_base64", alias = "__attachment_base64")]
    content_base64: Option<String>,
    #[serde(default)]
    content_text: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RichMessagingArgs {
    #[serde(default)]
    op: String,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    raw_args: Option<Vec<Value>>,

    // Target thread
    #[serde(default, alias = "threadId")]
    thread_id: Option<String>,
    #[serde(default, alias = "threadIds")]
    thread_ids: Option<Vec<String>>,
    #[serde(default)]
    thread_type: Option<String>,
    #[serde(default)]
    is_group: Option<bool>,
    #[serde(default, alias = "destType")]
    dest_type: Option<i64>,

    // sendMessage / forwardMessage / sendLink / sendVideo shared text & options
    #[serde(default, alias = "msg", alias = "text")]
    message: Option<String>,
    #[serde(default)]
    styles: Option<Vec<Value>>,
    #[serde(default)]
    urgency: Option<i64>,
    #[serde(default)]
    quote: Option<Value>,
    #[serde(default)]
    mentions: Option<Vec<Value>>,
    #[serde(default)]
    ttl: Option<i64>,
    #[serde(default)]
    reference: Option<Value>,

    // Attachments (sendMessage & uploadAttachment)
    #[serde(default)]
    attachments: Option<Vec<RichAttachmentInput>>,
    #[serde(default)]
    attachment_filename: Option<String>,
    #[serde(default)]
    attachment_base64: Option<String>,
    #[serde(default)]
    attachment_text: Option<String>,

    // sendLink / parseLink
    #[serde(default, alias = "url")]
    link: Option<String>,

    // sendCard
    #[serde(default, alias = "userId")]
    user_id: Option<String>,
    #[serde(default, alias = "phoneNumber")]
    phone_number: Option<String>,

    // sendBankCard
    #[serde(default, alias = "binBank")]
    bin_bank: Option<i64>,
    #[serde(default, alias = "numAccBank")]
    num_acc_bank: Option<String>,
    #[serde(default, alias = "nameAccBank")]
    name_acc_bank: Option<String>,

    // sendVoice / sendVideo
    #[serde(default, alias = "voiceUrl")]
    voice_url: Option<String>,
    #[serde(default, alias = "videoUrl")]
    video_url: Option<String>,
    #[serde(default, alias = "thumbnailUrl")]
    thumbnail_url: Option<String>,
    #[serde(default)]
    duration: Option<i64>,
    #[serde(default)]
    width: Option<i64>,
    #[serde(default)]
    height: Option<i64>,

    // Stickers
    #[serde(default, alias = "stickerId", alias = "id")]
    sticker_id: Option<i64>,
    #[serde(default, alias = "stickerIds")]
    sticker_ids: Option<Vec<i64>>,
    #[serde(default, alias = "cateId")]
    cate_id: Option<i64>,
    #[serde(default, alias = "stickerType")]
    sticker_type: Option<i64>,
    #[serde(default)]
    keyword: Option<String>,
    #[serde(default)]
    limit: Option<i64>,

    // addReaction / undo / deleteMessage / deleteChat
    #[serde(default)]
    icon: Option<Value>,
    #[serde(default, alias = "msgId")]
    msg_id: Option<Value>,
    #[serde(default, alias = "cliMsgId")]
    cli_msg_id: Option<Value>,
    #[serde(default, alias = "uidFrom")]
    uid_from: Option<String>,
    #[serde(default, alias = "onlyMe")]
    only_me: Option<bool>,
    #[serde(default, alias = "lastMessage")]
    last_message: Option<Value>,
    #[serde(default, alias = "ownerId")]
    owner_id: Option<String>,
    #[serde(default, alias = "globalMsgId")]
    global_msg_id: Option<Value>,

    // sendDeliveredEvent / sendSeenEvent
    #[serde(default, alias = "isSeen")]
    is_seen: Option<bool>,
    #[serde(default)]
    messages: Option<Value>,

    // sendReport
    #[serde(default)]
    reason: Option<i64>,
    #[serde(default)]
    content: Option<String>,
}

fn collect_attachment_sources(
    attachments: Option<Vec<RichAttachmentInput>>,
    single_filename: Option<String>,
    single_base64: Option<String>,
    single_text: Option<String>,
) -> Result<Vec<Value>, ToolOutput> {
    let mut out = Vec::new();
    if let Some(items) = attachments {
        for item in items {
            let src = build_attachment_source_value(
                &item.filename,
                item.content_base64.as_deref(),
                item.content_text.as_deref(),
            )?;
            out.push(src);
        }
    }
    if let Some(fname) = clean_opt_str(single_filename) {
        let src = build_attachment_source_value(
            &fname,
            single_base64.as_deref(),
            single_text.as_deref(),
        )?;
        out.push(src);
    }
    Ok(out)
}

/// `zalo_rich_messaging` tool handler covering all 17 `messaging` APIs, all 4 `stickers` APIs,
/// and `deleteChat` (22 ops total).
pub struct ZaloRichMessagingTool {
    state: Arc<ConnectorsState>,
    spec: ToolSpecMeta,
}

impl ZaloRichMessagingTool {
    pub fn new(state: Arc<ConnectorsState>) -> Self {
        let spec = ToolSpecMeta {
            name: "zalo_rich_messaging".to_string(),
            description: "Gửi và tương tác tin nhắn đa phương tiện trên Zalo qua zca-js@2.1.2: tin nhắn kèm tệp/quote/mention/style, liên kết, danh thiếp, thẻ ngân hàng, thoại, video, nhãn dán (sticker), chuyển tiếp, thả cảm xúc, thu hồi, xóa tin/xóa hội thoại, báo cáo, tải lên tệp đính kèm, phân tích URL và sự kiện typing/delivered/seen (17 API messaging + 4 API stickers + deleteChat).".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "op": {
                        "type": "string",
                        "enum": [
                            "sendMessage",
                            "sendLink",
                            "sendCard",
                            "sendBankCard",
                            "sendVoice",
                            "sendVideo",
                            "sendSticker",
                            "forwardMessage",
                            "addReaction",
                            "undo",
                            "deleteMessage",
                            "deleteChat",
                            "sendTypingEvent",
                            "sendDeliveredEvent",
                            "sendSeenEvent",
                            "sendReport",
                            "uploadAttachment",
                            "parseLink",
                            "getStickers",
                            "getStickersDetail",
                            "getStickerCategoryDetail",
                            "searchSticker"
                        ],
                        "description": "Tên hành động zca-js thuộc nhóm messaging (17 hàm), stickers (4 hàm) hoặc deleteChat."
                    },
                    "account_id": {
                        "type": "string",
                        "description": "Mã tài khoản Zalo cá nhân (tùy chọn)."
                    },
                    "thread_id": { "type": "string", "description": "Mã hội thoại đích (userId hoặc groupId)." },
                    "thread_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Danh sách mã hội thoại đích cho forwardMessage."
                    },
                    "thread_type": { "type": "string", "description": "'user' (0) hoặc 'group' (1)." },
                    "is_group": { "type": "boolean", "description": "true nếu hội thoại là nhóm." },
                    "dest_type": {
                        "type": "integer",
                        "description": "DestType cho sendTypingEvent (1=Group, 3=User, 5=Page)."
                    },
                    "message": { "type": "string", "description": "Nội dung văn bản tin nhắn (sendMessage, sendLink, sendVideo, forwardMessage)." },
                    "styles": { "type": "array", "description": "Danh sách Style định dạng văn bản cho sendMessage." },
                    "urgency": { "type": "integer", "description": "Mức độ khẩn cho sendMessage (0=Default, 1=Important, 2=Urgent)." },
                    "quote": { "type": "object", "description": "Object SendMessageQuote trích dẫn tin nhắn cho sendMessage." },
                    "mentions": { "type": "array", "description": "Danh sách Mention `{ pos, uid, len }` cho sendMessage." },
                    "ttl": { "type": "integer", "description": "Thời gian tự hủy tin nhắn (milliseconds)." },
                    "reference": {
                        "type": "object",
                        "description": "Object `{ id, ts, logSrcType, fwLvl }` tham chiếu tin nhắn gốc khi forwardMessage."
                    },
                    "attachments": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "filename": { "type": "string" },
                                "content_base64": { "type": "string" },
                                "content_text": { "type": "string" }
                            },
                            "required": ["filename"]
                        },
                        "description": "Danh sách tệp đính kèm cho sendMessage hoặc uploadAttachment."
                    },
                    "attachment_filename": { "type": "string", "description": "Tên tệp khi gửi nhanh 1 tệp đính kèm." },
                    "attachment_base64": { "type": "string", "description": "Nội dung base64 khi gửi nhanh 1 tệp đính kèm." },
                    "attachment_text": { "type": "string", "description": "Nội dung văn bản UTF-8 khi gửi nhanh 1 tệp đính kèm." },
                    "link": { "type": "string", "description": "URL dùng cho sendLink hoặc parseLink." },
                    "user_id": { "type": "string", "description": "userId danh thiếp cho sendCard." },
                    "phone_number": { "type": "string", "description": "Số điện thoại đính kèm danh thiếp cho sendCard (tùy chọn)." },
                    "bin_bank": { "type": "integer", "description": "Mã BIN ngân hàng (VD: 970436 = Vietcombank) cho sendBankCard." },
                    "num_acc_bank": { "type": "string", "description": "Số tài khoản ngân hàng cho sendBankCard." },
                    "name_acc_bank": { "type": "string", "description": "Tên chủ tài khoản ngân hàng cho sendBankCard (tùy chọn)." },
                    "voice_url": { "type": "string", "description": "URL tệp âm thanh cho sendVoice." },
                    "video_url": { "type": "string", "description": "URL tệp video cho sendVideo." },
                    "thumbnail_url": { "type": "string", "description": "URL ảnh đại diện video cho sendVideo." },
                    "duration": { "type": "integer", "description": "Thời lượng video (milliseconds) cho sendVideo." },
                    "width": { "type": "integer", "description": "Chiều rộng video (px) cho sendVideo." },
                    "height": { "type": "integer", "description": "Chiều cao video (px) cho sendVideo." },
                    "sticker_id": { "type": "integer", "description": "Mã sticker cho sendSticker hoặc getStickersDetail." },
                    "sticker_ids": {
                        "type": "array",
                        "items": { "type": "integer" },
                        "description": "Danh sách mã sticker cho getStickersDetail."
                    },
                    "cate_id": { "type": "integer", "description": "Mã bộ sticker (cateId) cho sendSticker hoặc getStickerCategoryDetail." },
                    "sticker_type": { "type": "integer", "description": "Loại sticker (type) cho sendSticker." },
                    "keyword": { "type": "string", "description": "Từ khóa tìm sticker cho getStickers hoặc searchSticker." },
                    "limit": { "type": "integer", "description": "Giới hạn số lượng kết quả cho searchSticker." },
                    "icon": { "description": "Chuỗi biểu tượng (VD: '/-heart') hoặc object CustomReaction `{ rType, source, icon }` cho addReaction." },
                    "msg_id": { "description": "msgId của tin nhắn đích (addReaction, undo, deleteMessage)." },
                    "cli_msg_id": { "description": "cliMsgId của tin nhắn đích (addReaction, undo, deleteMessage, deleteChat)." },
                    "uid_from": { "type": "string", "description": "uidFrom người gửi tin nhắn (deleteMessage)." },
                    "only_me": { "type": "boolean", "description": "Xóa chỉ ở phía mình (mặc định true) cho deleteMessage." },
                    "last_message": {
                        "type": "object",
                        "description": "Object `{ ownerId, cliMsgId, globalMsgId }` cho deleteChat."
                    },
                    "owner_id": { "type": "string", "description": "ownerId tin nhắn cuối cho deleteChat." },
                    "global_msg_id": { "description": "globalMsgId tin nhắn cuối cho deleteChat." },
                    "is_seen": { "type": "boolean", "description": "Cờ isSeen cho sendDeliveredEvent (mặc định false)." },
                    "messages": {
                        "description": "Object hoặc mảng `{ msgId, cliMsgId, uidFrom, idTo, msgType, st, at, cmd, ts }` cho sendDeliveredEvent / sendSeenEvent."
                    },
                    "reason": {
                        "type": "integer",
                        "description": "Lý do báo cáo cho sendReport: 1=Sensitive, 2=Annoy, 3=Fraud, 0=Other (yêu cầu content)."
                    },
                    "content": { "type": "string", "description": "Nội dung báo cáo khi reason=0 trong sendReport." },
                    "raw_args": {
                        "type": "array",
                        "description": "Mảng đối số vị trí truyền thẳng cho hàm zca-js tương ứng."
                    }
                },
                "required": ["op"]
            }),
            timeout_s: 35.0,
            max_result_chars: 24000,
            read_only: false,
            prompt_args: vec![],
            network: ToolNetwork::Internal,
        };
        Self { state, spec }
    }

    async fn call_inner(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolOutput> {
        let _qc = check_zalo_operator_caller(&self.state, ctx, None).await?;

        let parsed: RichMessagingArgs = serde_json::from_value(args).map_err(|err| {
            ToolOutput::err(format!("Tham số zalo_rich_messaging không hợp lệ: {err}"))
        })?;

        let op_raw = parsed.op.trim();
        if op_raw.is_empty() {
            return Err(ToolOutput::err("Thiếu tham số bắt buộc `op`."));
        }

        let (action, proactive): (&'static str, bool) = match op_raw {
            // messaging (17)
            "sendMessage" | "send_message" => ("sendMessage", true),
            "sendLink" | "send_link" => ("sendLink", true),
            "sendCard" | "send_card" => ("sendCard", true),
            "sendBankCard" | "send_bank_card" => ("sendBankCard", true),
            "sendVoice" | "send_voice" => ("sendVoice", true),
            "sendVideo" | "send_video" => ("sendVideo", true),
            "sendSticker" | "send_sticker" => ("sendSticker", true),
            "forwardMessage" | "forward_message" => ("forwardMessage", true),
            "addReaction" | "add_reaction" => ("addReaction", true),
            "undo" | "undo_message" => ("undo", true),
            "deleteMessage" | "delete_message" => ("deleteMessage", false),
            "sendTypingEvent" | "send_typing_event" => ("sendTypingEvent", true),
            "sendDeliveredEvent" | "send_delivered_event" => ("sendDeliveredEvent", true),
            "sendSeenEvent" | "send_seen_event" => ("sendSeenEvent", true),
            "sendReport" | "send_report" => ("sendReport", true),
            "uploadAttachment" | "upload_attachment" => ("uploadAttachment", false),
            "parseLink" | "parse_link" => ("parseLink", false),

            // stickers (4)
            "getStickers" | "get_stickers" => ("getStickers", false),
            "getStickersDetail" | "get_stickers_detail" => ("getStickersDetail", false),
            "getStickerCategoryDetail" | "get_sticker_category_detail" => {
                ("getStickerCategoryDetail", false)
            }
            "searchSticker" | "search_sticker" => ("searchSticker", false),

            // conversation history deletion (also reachable from rich messaging)
            "deleteChat" | "delete_chat" => ("deleteChat", false),

            other => {
                return Err(ToolOutput::err(format!(
                    "Hành động `op` không được hỗ trợ trong zalo_rich_messaging: `{other}`."
                )));
            }
        };

        let account_id = clean_opt_str(parsed.account_id);
        let thread_type = parse_thread_type(parsed.thread_type.as_deref(), parsed.is_group);

        let zca_args = if let Some(raw) = parsed.raw_args {
            raw
        } else {
            match action {
                "sendMessage" => {
                    // (message: MessageContent | string, threadId: string, type?: ThreadType)
                    let tid = req_str(parsed.thread_id, "thread_id")?;
                    let msg_text = clean_opt_str(parsed.message).unwrap_or_default();
                    let built_attachments = collect_attachment_sources(
                        parsed.attachments,
                        parsed.attachment_filename,
                        parsed.attachment_base64,
                        parsed.attachment_text,
                    )?;
                    if msg_text.is_empty() && built_attachments.is_empty() {
                        return Err(ToolOutput::err(
                            "sendMessage yêu cầu ít nhất `message` hoặc `attachments`.",
                        ));
                    }
                    let mut content = Map::new();
                    content.insert("msg".to_string(), Value::String(msg_text));
                    if let Some(styles) = parsed.styles {
                        if !styles.is_empty() {
                            content.insert("styles".to_string(), Value::Array(styles));
                        }
                    }
                    if let Some(urgency) = parsed.urgency {
                        content.insert("urgency".to_string(), json!(urgency));
                    }
                    if let Some(quote) = parsed.quote {
                        if !quote.is_null() {
                            content.insert("quote".to_string(), quote);
                        }
                    }
                    if let Some(mentions) = parsed.mentions {
                        if !mentions.is_empty() {
                            content.insert("mentions".to_string(), Value::Array(mentions));
                        }
                    }
                    if !built_attachments.is_empty() {
                        content.insert("attachments".to_string(), Value::Array(built_attachments));
                    }
                    if let Some(ttl) = parsed.ttl {
                        content.insert("ttl".to_string(), json!(ttl));
                    }
                    vec![Value::Object(content), Value::String(tid), json!(thread_type)]
                }
                "sendLink" => {
                    // (options: { link: string; msg?: string; ttl?: number }, threadId: string, type?: ThreadType)
                    let link = req_str(parsed.link, "link")?;
                    let tid = req_str(parsed.thread_id, "thread_id")?;
                    let mut opts = Map::new();
                    opts.insert("link".to_string(), Value::String(link));
                    if let Some(msg) = clean_opt_str(parsed.message) {
                        opts.insert("msg".to_string(), Value::String(msg));
                    }
                    if let Some(ttl) = parsed.ttl {
                        opts.insert("ttl".to_string(), json!(ttl));
                    }
                    vec![Value::Object(opts), Value::String(tid), json!(thread_type)]
                }
                "sendCard" => {
                    // (options: { userId: string; phoneNumber?: string; ttl?: number }, threadId: string, type?: ThreadType)
                    let uid = req_str(parsed.user_id, "user_id")?;
                    let tid = req_str(parsed.thread_id, "thread_id")?;
                    let mut opts = Map::new();
                    opts.insert("userId".to_string(), Value::String(uid));
                    if let Some(phone) = clean_opt_str(parsed.phone_number) {
                        opts.insert("phoneNumber".to_string(), Value::String(phone));
                    }
                    if let Some(ttl) = parsed.ttl {
                        opts.insert("ttl".to_string(), json!(ttl));
                    }
                    vec![Value::Object(opts), Value::String(tid), json!(thread_type)]
                }
                "sendBankCard" => {
                    // (payload: { binBank: BinBankCard; numAccBank: string; nameAccBank?: string }, threadId: string, type?: ThreadType)
                    let bin_bank = req_i64(parsed.bin_bank, "bin_bank")?;
                    let num_acc = req_str(parsed.num_acc_bank, "num_acc_bank")?;
                    let tid = req_str(parsed.thread_id, "thread_id")?;
                    let mut payload = Map::new();
                    payload.insert("binBank".to_string(), json!(bin_bank));
                    payload.insert("numAccBank".to_string(), Value::String(num_acc));
                    if let Some(name) = clean_opt_str(parsed.name_acc_bank) {
                        payload.insert("nameAccBank".to_string(), Value::String(name));
                    }
                    vec![
                        Value::Object(payload),
                        Value::String(tid),
                        json!(thread_type),
                    ]
                }
                "sendVoice" => {
                    // (options: { voiceUrl: string; ttl?: number }, threadId: string, type?: ThreadType)
                    let voice_url = req_str(parsed.voice_url, "voice_url")?;
                    let tid = req_str(parsed.thread_id, "thread_id")?;
                    let mut opts = Map::new();
                    opts.insert("voiceUrl".to_string(), Value::String(voice_url));
                    if let Some(ttl) = parsed.ttl {
                        opts.insert("ttl".to_string(), json!(ttl));
                    }
                    vec![Value::Object(opts), Value::String(tid), json!(thread_type)]
                }
                "sendVideo" => {
                    // (options: { videoUrl, thumbnailUrl, msg?, duration?, width?, height?, ttl? }, threadId, type?)
                    let video_url = req_str(parsed.video_url, "video_url")?;
                    let thumbnail_url = req_str(parsed.thumbnail_url, "thumbnail_url")?;
                    let tid = req_str(parsed.thread_id, "thread_id")?;
                    let mut opts = Map::new();
                    opts.insert("videoUrl".to_string(), Value::String(video_url));
                    opts.insert("thumbnailUrl".to_string(), Value::String(thumbnail_url));
                    if let Some(msg) = clean_opt_str(parsed.message) {
                        opts.insert("msg".to_string(), Value::String(msg));
                    }
                    if let Some(duration) = parsed.duration {
                        opts.insert("duration".to_string(), json!(duration));
                    }
                    if let Some(width) = parsed.width {
                        opts.insert("width".to_string(), json!(width));
                    }
                    if let Some(height) = parsed.height {
                        opts.insert("height".to_string(), json!(height));
                    }
                    if let Some(ttl) = parsed.ttl {
                        opts.insert("ttl".to_string(), json!(ttl));
                    }
                    vec![Value::Object(opts), Value::String(tid), json!(thread_type)]
                }
                "sendSticker" => {
                    // (sticker: { id: number; cateId: number; type: number }, threadId: string, type?: ThreadType)
                    let id = req_i64(parsed.sticker_id, "sticker_id")?;
                    let cate_id = req_i64(parsed.cate_id, "cate_id")?;
                    let st_type = req_i64(parsed.sticker_type, "sticker_type")?;
                    let tid = req_str(parsed.thread_id, "thread_id")?;
                    vec![
                        json!({
                            "id": id,
                            "cateId": cate_id,
                            "type": st_type,
                        }),
                        Value::String(tid),
                        json!(thread_type),
                    ]
                }
                "forwardMessage" => {
                    // (payload: { message: string; ttl?: number; reference?: ... }, threadIds: string[], type?: ThreadType)
                    let msg = req_str(parsed.message, "message")?;
                    let mut target_ids = clean_str_vec(parsed.thread_ids);
                    if target_ids.is_empty() {
                        target_ids.push(req_str(parsed.thread_id, "thread_ids")?);
                    }
                    let mut payload = Map::new();
                    payload.insert("message".to_string(), Value::String(msg));
                    if let Some(ttl) = parsed.ttl {
                        payload.insert("ttl".to_string(), json!(ttl));
                    }
                    if let Some(reference) = parsed.reference {
                        if !reference.is_null() {
                            payload.insert("reference".to_string(), reference);
                        }
                    }
                    vec![
                        Value::Object(payload),
                        json!(target_ids),
                        json!(thread_type),
                    ]
                }
                "addReaction" => {
                    // (icon: Reactions | CustomReaction, dest: { data: { msgId, cliMsgId }, threadId, type })
                    let icon = match parsed.icon {
                        Some(Value::String(s)) => {
                            let clean = req_str(Some(s), "icon")?;
                            Value::String(clean)
                        }
                        Some(v @ Value::Object(_)) => v,
                        _ => {
                            return Err(ToolOutput::err(
                                "Thiếu tham số `icon` (chuỗi reaction như '/-heart' hoặc object CustomReaction).",
                            ));
                        }
                    };
                    let msg_id = req_id_str(parsed.msg_id, "msg_id")?;
                    let cli_msg_id = req_id_str(parsed.cli_msg_id, "cli_msg_id")?;
                    let tid = req_str(parsed.thread_id, "thread_id")?;
                    vec![
                        icon,
                        json!({
                            "data": {
                                "msgId": msg_id,
                                "cliMsgId": cli_msg_id,
                            },
                            "threadId": tid,
                            "type": thread_type,
                        }),
                    ]
                }
                "undo" => {
                    // (payload: { msgId: string | number; cliMsgId: string | number }, threadId: string, type?: ThreadType)
                    let msg_id = req_id_str(parsed.msg_id, "msg_id")?;
                    let cli_msg_id = req_id_str(parsed.cli_msg_id, "cli_msg_id")?;
                    let tid = req_str(parsed.thread_id, "thread_id")?;
                    vec![
                        json!({
                            "msgId": msg_id,
                            "cliMsgId": cli_msg_id,
                        }),
                        Value::String(tid),
                        json!(thread_type),
                    ]
                }
                "deleteMessage" => {
                    // (dest: { data: { cliMsgId, msgId, uidFrom }, threadId, type? }, onlyMe?: boolean)
                    let msg_id = req_id_str(parsed.msg_id, "msg_id")?;
                    let cli_msg_id = req_id_str(parsed.cli_msg_id, "cli_msg_id")?;
                    let uid_from = req_str(parsed.uid_from.or(parsed.owner_id), "uid_from")?;
                    let tid = req_str(parsed.thread_id, "thread_id")?;
                    let only_me = parsed.only_me.unwrap_or(true);
                    vec![
                        json!({
                            "data": {
                                "cliMsgId": cli_msg_id,
                                "msgId": msg_id,
                                "uidFrom": uid_from,
                            },
                            "threadId": tid,
                            "type": thread_type,
                        }),
                        json!(only_me),
                    ]
                }
                "deleteChat" => {
                    // (lastMessage: { ownerId, cliMsgId, globalMsgId }, threadId: string, type?: ThreadType)
                    let last_msg = build_delete_chat_last_message(
                        parsed.last_message,
                        parsed.owner_id.or(parsed.uid_from),
                        parsed.cli_msg_id,
                        parsed.global_msg_id.or(parsed.msg_id),
                    )?;
                    let tid = req_str(parsed.thread_id, "thread_id")?;
                    vec![last_msg, Value::String(tid), json!(thread_type)]
                }
                "sendTypingEvent" => {
                    // (threadId: string, type?: ThreadType, destType?: DestType)
                    let tid = req_str(parsed.thread_id, "thread_id")?;
                    let mut out = vec![Value::String(tid), json!(thread_type)];
                    if let Some(dt) = parsed.dest_type {
                        out.push(json!(dt));
                    }
                    out
                }
                "sendDeliveredEvent" => {
                    // (isSeen: boolean, messages: SendDeliveredEventMessageParams | SendDeliveredEventMessageParams[], type?: ThreadType)
                    let messages = parsed.messages.ok_or_else(|| {
                        ToolOutput::err(
                            "Thiếu tham số bắt buộc `messages` cho sendDeliveredEvent.",
                        )
                    })?;
                    if !messages.is_object() && !messages.is_array() {
                        return Err(ToolOutput::err(
                            "Tham số `messages` của sendDeliveredEvent phải là object hoặc mảng object.",
                        ));
                    }
                    vec![
                        json!(parsed.is_seen.unwrap_or(false)),
                        messages,
                        json!(thread_type),
                    ]
                }
                "sendSeenEvent" => {
                    // (messages: SendSeenEventMessageParams | SendSeenEventMessageParams[], type?: ThreadType)
                    let messages = parsed.messages.ok_or_else(|| {
                        ToolOutput::err("Thiếu tham số bắt buộc `messages` cho sendSeenEvent.")
                    })?;
                    if !messages.is_object() && !messages.is_array() {
                        return Err(ToolOutput::err(
                            "Tham số `messages` của sendSeenEvent phải là object hoặc mảng object.",
                        ));
                    }
                    vec![messages, json!(thread_type)]
                }
                "sendReport" => {
                    // (options: { reason: 1 | 2 | 3 } | { reason: 0; content: string }, threadId: string, type?: ThreadType)
                    let reason = req_i64(parsed.reason, "reason")?;
                    if !(0..=3).contains(&reason) {
                        return Err(ToolOutput::err(
                            "Tham số `reason` của sendReport chỉ chấp nhận 0 (Other), 1 (Sensitive), 2 (Annoy) hoặc 3 (Fraud).",
                        ));
                    }
                    let tid = req_str(parsed.thread_id, "thread_id")?;
                    let opts = if reason == 0 {
                        let content = req_str(parsed.content.or(parsed.message), "content")?;
                        json!({ "reason": 0, "content": content })
                    } else {
                        json!({ "reason": reason })
                    };
                    vec![opts, Value::String(tid), json!(thread_type)]
                }
                "uploadAttachment" => {
                    // (sources: AttachmentSource | AttachmentSource[], threadId: string, type?: ThreadType)
                    let tid = req_str(parsed.thread_id, "thread_id")?;
                    let sources = collect_attachment_sources(
                        parsed.attachments,
                        parsed.attachment_filename,
                        parsed.attachment_base64,
                        parsed.attachment_text,
                    )?;
                    if sources.is_empty() {
                        return Err(ToolOutput::err(
                            "uploadAttachment yêu cầu ít nhất một tệp trong `attachments` (hoặc `attachment_filename`).",
                        ));
                    }
                    vec![Value::Array(sources), Value::String(tid), json!(thread_type)]
                }
                "parseLink" => {
                    // (link: string)
                    let link = req_str(parsed.link, "link")?;
                    vec![Value::String(link)]
                }
                "getStickers" => {
                    // (keyword: string)
                    let kw = req_str(parsed.keyword, "keyword")?;
                    vec![Value::String(kw)]
                }
                "getStickersDetail" => {
                    // (stickerIds: number | number[])
                    let ids = match parsed.sticker_ids {
                        Some(list) if !list.is_empty() => list,
                        _ => vec![req_i64(parsed.sticker_id, "sticker_ids")?],
                    };
                    vec![json!(ids)]
                }
                "getStickerCategoryDetail" => {
                    // (cateId: number)
                    let cate_id = req_i64(parsed.cate_id, "cate_id")?;
                    vec![json!(cate_id)]
                }
                "searchSticker" => {
                    // (keyword: string, limit?: number)
                    let kw = req_str(parsed.keyword, "keyword")?;
                    let mut out = vec![Value::String(kw)];
                    if let Some(limit) = parsed.limit {
                        out.push(json!(limit));
                    }
                    out
                }
                _ => unreachable!(),
            }
        };

        Ok(execute_zalo_action(&self.state, account_id.as_deref(), action, zca_args, proactive).await)
    }
}

#[async_trait]
impl ToolHandler for ZaloRichMessagingTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        self.call_inner(args, ctx)
            .await
            .unwrap_or_else(|err_out| err_out)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Registration helper
// ─────────────────────────────────────────────────────────────────────────────

/// Returns the 3 social / organization / rich messaging Zalo `ToolHandler` instances.
pub fn social_action_tools(state: Arc<ConnectorsState>) -> Vec<Arc<dyn ToolHandler>> {
    vec![
        Arc::new(ZaloRemindersPollsNotesTool::new(state.clone())),
        Arc::new(ZaloContactsFriendsLabelsTool::new(state.clone())),
        Arc::new(ZaloRichMessagingTool::new(state)),
    ]
}
