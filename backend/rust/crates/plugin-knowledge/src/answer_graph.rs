//! Checked-numbers turn graph (`search -> answer -> check`) for answering from the knowledge
//! store. It always runs (no on/off switch).
//!
//! Flow:
//! ```text
//! search (code) ─found───────────────────────────► answer (model)
//!    └─not found, once, query >= SHORT_QUERY_WORDS words ─► rewrite (model, private) ┘ back to search
//!    (a shorter query skips rewrite and goes straight to answer: one model call fewer)
//! answer ─► check (code) ─ok─► send
//!              ├─stray numbers, once ─► answer again, told why
//!              └─again ─► safe_answer (model, no numbers) ─► check_safe ─ok─► send
//!                                                                  └────────► send_fixed
//! ```

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, OnceLock};

use agent_proto::{
    CodeStepRunner, Edge, EdgeOn, ModelOutcome, Role, TurnGraphSpec, TurnStep, TurnStepDecision,
    TurnView,
};
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Timelike, Utc};
use chrono_tz::Tz;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::plugin::KnowledgeRuntime;
use crate::search::tool_text;
use crate::text::truncate_chars;

pub const REWRITES: usize = 1;
pub const REVISIONS: usize = 1;
pub const SHORT_WORDS: usize = 6;
/// A search query with fewer words than this skips the `rewrite` step when nothing is found
/// (greetings, thanks, one-word fragments): rewriting them rarely finds anything and costs a
/// model call. Counted on the query actually searched (`asked` already joined the previous
/// user message when the current one was short).
pub const SHORT_QUERY_WORDS: usize = 4;
pub const MAX_NODES: usize = 20;
pub const SYSTEM_NOTE_PREFIX: &str = "[System";

pub const UNSURE_REPLY: &str =
    "Dạ em chưa có thông tin chắc chắn cho câu này, em chuyển nhân viên hỗ trợ mình ạ.";

const FACTS_NOTE_PREFIX: &str = "## Dữ kiện tìm được cho lượt này
Code đã tìm trong kho tri thức cho câu hỏi này; không cần gọi `kb_search` lại cho cùng câu hỏi.

";

const FACTS_NOTE_SUFFIX: &str = "

Chỉ nêu con số có trong dữ kiện trên hoặc kết quả công cụ của lượt này; câu trả lời được code kiểm con số trước khi gửi. Dữ kiện chỉ để mình biết: khi trả lời khách thì nói bằng lời của mình, không nhắc \"dữ kiện\" hay \"tài liệu\".";

const NO_FACTS_NOTE: &str = "## Không tìm thấy dữ kiện
Code đã tìm trong kho tri thức mà không thấy đoạn nào cho câu này.
- Câu cần thông tin riêng của cơ sở thì nói thật là chưa có, không đoán, mời khách để lại liên lạc để nhân viên báo lại.
- Câu kiến thức chung thì trả lời ngắn gọn bình thường, không cần câu miễn trừ; không nêu con số riêng của cơ sở.
- Câu chào hay câu không cần tra thì trả lời bình thường.";

const SAFE_NOTE: &str = "## Trả lời không có con số
Hai lần trả lời trước nêu con số không có trong dữ kiện. Viết lại mà KHÔNG nêu chữ số nào: nói bằng lời điều chắc chắn, và mời khách để lại liên lạc để nhân viên báo con số chính xác.";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnswerState {
    pub query: String,
    pub variants: Vec<String>,
    pub facts: String,
    pub found: bool,
    pub ok: bool,
    pub rewrites: usize,
    pub revisions: usize,
    pub unsure_reply: String,
}

impl Default for AnswerState {
    fn default() -> Self {
        Self {
            query: String::new(),
            variants: Vec::new(),
            facts: String::new(),
            found: false,
            ok: false,
            rewrites: 0,
            revisions: 0,
            unsure_reply: UNSURE_REPLY.to_string(),
        }
    }
}

fn number_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(\d{1,3}(?:[.,]\d{3})+|\d+(?:[.,]\d+)?)(?:\s*(triệu|tr|tỷ|nghìn|ngàn|k)\b|\s*(%))?",
        )
        .expect("valid number regex")
    })
}

fn thousands_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\d{1,3}(?:[.,]\d{3})+$").expect("valid thousands regex"))
}

fn json_obj_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)\{.*\}").expect("valid json obj regex"))
}

fn scale_factor(scale: Option<&str>) -> f64 {
    match scale.map(str::to_lowercase).as_deref() {
        Some("triệu") | Some("tr") => 1e6,
        Some("tỷ") => 1e9,
        Some("nghìn") | Some("ngàn") | Some("k") => 1e3,
        _ => 1.0,
    }
}

fn canonical_number(raw: &str, scale: Option<&str>) -> Option<u64> {
    let parsed: f64 = if thousands_regex().is_match(raw) {
        let digits: String = raw.chars().filter(|&c| c != '.' && c != ',').collect();
        digits.parse().ok()?
    } else {
        let normalized = raw.replace(',', ".");
        normalized.parse().ok()?
    };
    let scaled = parsed * scale_factor(scale);
    if !scaled.is_finite() {
        return None;
    }
    let rounded = (scaled * 100.0).round() / 100.0;
    if rounded == 0.0 {
        Some(0.0_f64.to_bits())
    } else {
        Some(rounded.to_bits())
    }
}

fn preceded_by_num_sep(text: &str, byte_start: usize) -> bool {
    if byte_start == 0 {
        return false;
    }
    let prev = text.as_bytes()[byte_start - 1];
    prev.is_ascii_digit() || prev == b'.' || prev == b','
}

/// Every canonical numeric value a text may represent (with and without its unit).
pub fn numbers(text: &str) -> HashSet<u64> {
    let mut held = HashSet::new();
    for cap in number_regex().captures_iter(text) {
        let Some(whole) = cap.get(0) else {
            continue;
        };
        if preceded_by_num_sep(text, whole.start()) {
            continue;
        }
        let Some(raw) = cap.get(1).map(|m| m.as_str()) else {
            continue;
        };
        let scale = cap.get(2).map(|m| m.as_str());
        if let Some(v) = canonical_number(raw, scale) {
            held.insert(v);
        }
        if let Some(v) = canonical_number(raw, None) {
            held.insert(v);
        }
    }
    held
}

/// Numbers appearing in an assistant draft, skipping list bullets like `1.` or `2)` at line start.
pub fn drafted_numbers(text: &str) -> Vec<(String, u64)> {
    let mut found = Vec::new();
    for cap in number_regex().captures_iter(text) {
        let Some(whole) = cap.get(0) else {
            continue;
        };
        if preceded_by_num_sep(text, whole.start()) {
            continue;
        }
        let Some(g1) = cap.get(1) else {
            continue;
        };
        let scale = cap.get(2).map(|m| m.as_str());

        let line_start = text[..whole.start()]
            .rfind('\n')
            .map(|pos| pos + 1)
            .unwrap_or(0);
        let before_on_line = &text[line_start..whole.start()];
        let after_char = text[g1.end()..].chars().next();
        if before_on_line.trim().is_empty()
            && matches!(after_char, Some('.') | Some(')'))
            && scale.is_none()
        {
            continue;
        }

        if let Some(val) = canonical_number(g1.as_str(), scale) {
            found.push((whole.as_str().trim().to_string(), val));
        }
    }
    found
}

/// Today's local date and time in the business's timezone so a reply may reference them.
pub fn day_text(now: DateTime<Utc>, zone: Tz) -> String {
    let local = now.with_timezone(&zone);
    format!(
        "{}/{}/{} {}:{}",
        local.day(),
        local.month(),
        local.year(),
        local.hour(),
        local.minute()
    )
}

/// Extracts the search question from the current turn, joining the previous user message
/// when the current message is shorter than `SHORT_WORDS`.
pub fn asked(view: &TurnView) -> String {
    let text = view.user_text.trim();
    if text.split_whitespace().count() >= SHORT_WORDS {
        return truncate_chars(text, 300).to_string();
    }

    let theirs: Vec<String> = view
        .history
        .iter()
        .filter(|m| m.role == Role::User)
        .map(|m| m.text().trim().to_string())
        .filter(|t| !t.is_empty() && !t.starts_with(SYSTEM_NOTE_PREFIX))
        .collect();

    if theirs.len() >= 2 {
        let before = &theirs[theirs.len() - 2];
        let joined = format!("{before}\n{text}");
        truncate_chars(joined.trim(), 300).to_string()
    } else {
        truncate_chars(text, 300).to_string()
    }
}

struct SearchStepRunner {
    runtime: Arc<KnowledgeRuntime>,
}

#[async_trait]
impl CodeStepRunner for SearchStepRunner {
    async fn run(&self, state: &Value, view: &TurnView) -> anyhow::Result<TurnStepDecision> {
        let current_query = state
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let question = if current_query.is_empty() {
            asked(view)
        } else {
            current_query.to_string()
        };

        let variants: Vec<String> = state
            .get("variants")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        let settings = self.runtime.settings().await?;
        let unsure_reply = settings
            .get("answer")
            .and_then(|a| a.get("unsure_reply"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(UNSURE_REPLY)
            .to_string();

        let result = self
            .runtime
            .search_for(
                &question,
                &variants,
                view.now,
                view.channel.as_deref().unwrap_or(""),
                None,
            )
            .await?;
        let found = !result.final_hits.is_empty();
        let facts = if found {
            tool_text(&result)
        } else {
            String::new()
        };

        let mut patch = Map::new();
        patch.insert("query".to_string(), Value::String(question));
        patch.insert("facts".to_string(), Value::String(facts));
        patch.insert("found".to_string(), Value::Bool(found));
        patch.insert("unsure_reply".to_string(), Value::String(unsure_reply));

        Ok(TurnStepDecision {
            patch,
            note: format!("{} đoạn", result.final_hits.len()),
        })
    }
}

struct CheckStepRunner {
    zone: Tz,
}

#[async_trait]
impl CodeStepRunner for CheckStepRunner {
    async fn run(&self, state: &Value, view: &TurnView) -> anyhow::Result<TurnStepDecision> {
        let facts = state.get("facts").and_then(Value::as_str).unwrap_or("");
        let mut corpus = String::with_capacity(
            facts.len() + view.user_text.len() + 64 + view.tool_texts.iter().map(String::len).sum::<usize>(),
        );
        corpus.push_str(facts);
        for t in &view.tool_texts {
            corpus.push(' ');
            corpus.push_str(t);
        }
        corpus.push(' ');
        corpus.push_str(&view.user_text);
        corpus.push(' ');
        corpus.push_str(&day_text(view.now, self.zone));

        let held = numbers(&corpus);
        let mut stray = Vec::new();
        let mut seen = HashSet::new();
        for (raw, val) in drafted_numbers(&view.draft) {
            if !held.contains(&val) && seen.insert(raw.clone()) {
                stray.push(raw);
            }
        }

        let mut patch = Map::new();
        if stray.is_empty() {
            patch.insert("ok".to_string(), Value::Bool(true));
            return Ok(TurnStepDecision {
                patch,
                note: String::new(),
            });
        }

        patch.insert("ok".to_string(), Value::Bool(false));
        let listed = stray.join(", ");
        Ok(TurnStepDecision {
            patch,
            note: format!(
                "Các số {listed} không có trong dữ kiện tìm được: chỉ nêu con số có trong dữ kiện, hoặc không nêu."
            ),
        })
    }
}

fn parse_rewritten(_state: &Value, outcome: &ModelOutcome) -> Map<String, Value> {
    let Some(found) = json_obj_regex().find(&outcome.text) else {
        return Map::new();
    };
    let Ok(Value::Object(data)) = serde_json::from_str::<Value>(found.as_str()) else {
        return Map::new();
    };
    let Some(query) = data.get("query").and_then(Value::as_str) else {
        return Map::new();
    };
    let trimmed = query.trim();
    if trimmed.chars().count() < 2 {
        return Map::new();
    }

    let variants: Vec<Value> = data
        .get("alternatives")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| s.chars().count() >= 2)
                .take(2)
                .map(|s| Value::String(truncate_chars(s, 300).to_string()))
                .collect()
        })
        .unwrap_or_default();

    let mut patch = Map::new();
    patch.insert(
        "query".to_string(),
        Value::String(truncate_chars(trimmed, 300).to_string()),
    );
    patch.insert("variants".to_string(), Value::Array(variants));
    patch
}

/// True when the searched query is too short to be worth a model rewrite.
fn short_query(state: &Value) -> bool {
    let query = state.get("query").and_then(Value::as_str).unwrap_or("");
    query.split_whitespace().count() < SHORT_QUERY_WORDS
}

fn rewrite_instruction(state: &Value) -> String {
    let query = state.get("query").and_then(Value::as_str).unwrap_or("");
    format!(
        "## Viết lại câu tìm\nTìm trong kho tri thức với câu \"{query}\" không thấy gì. Dựa vào cuộc chat, viết lại điều khách đang hỏi cho đủ ý (ghép\nchủ đề hay nhu cầu đang nói), và tối đa hai cách hỏi khác dùng từ mà tài liệu hay dùng (tên dịch vụ, sản phẩm, chính sách, hoặc tên vấn đề/nhu cầu).\nChỉ trả về một dòng JSON, không gì khác: {{\"query\": \"...\", \"alternatives\": [\"...\"]}}"
    )
}

fn answer_instruction(state: &Value) -> String {
    let found = state.get("found").and_then(Value::as_bool).unwrap_or(false);
    if found {
        let facts = state.get("facts").and_then(Value::as_str).unwrap_or("");
        format!("{FACTS_NOTE_PREFIX}{facts}{FACTS_NOTE_SUFFIX}")
    } else {
        NO_FACTS_NOTE.to_string()
    }
}

/// Builds the `knowledge_answer` `TurnGraphSpec` validated against H3 graph rules.
pub fn answer_graph(runtime: Arc<KnowledgeRuntime>) -> TurnGraphSpec {
    let zone = runtime.zone();
    let initial_state = serde_json::to_value(AnswerState::default()).unwrap_or_else(|_| json!({}));
    let state_fields = vec![
        "query".to_string(),
        "variants".to_string(),
        "facts".to_string(),
        "found".to_string(),
        "ok".to_string(),
        "rewrites".to_string(),
        "revisions".to_string(),
        "unsure_reply".to_string(),
    ];

    let mut counters = BTreeMap::new();
    counters.insert("rewrites".to_string(), REWRITES);
    counters.insert("revisions".to_string(), REVISIONS);

    let nodes = vec![
        TurnStep::Code {
            id: "search".to_string(),
            runner: Arc::new(SearchStepRunner {
                runtime: runtime.clone(),
            }),
        },
        TurnStep::Model {
            id: "rewrite".to_string(),
            instruction: Arc::new(rewrite_instruction),
            tools: Some(Vec::new()),
            max_steps: 1,
            keep: false,
            after: Some(Arc::new(parse_rewritten)),
        },
        TurnStep::Model {
            id: "answer".to_string(),
            instruction: Arc::new(answer_instruction),
            tools: None,
            max_steps: 3,
            keep: true,
            after: None,
        },
        TurnStep::Code {
            id: "check".to_string(),
            runner: Arc::new(CheckStepRunner { zone }),
        },
        TurnStep::Model {
            id: "safe_answer".to_string(),
            instruction: Arc::new(|_| SAFE_NOTE.to_string()),
            tools: Some(Vec::new()),
            max_steps: 1,
            keep: true,
            after: None,
        },
        TurnStep::Code {
            id: "check_safe".to_string(),
            runner: Arc::new(CheckStepRunner { zone }),
        },
        TurnStep::Send {
            id: "send".to_string(),
            text: None,
        },
        TurnStep::Send {
            id: "send_fixed".to_string(),
            text: Some(Arc::new(|state: &Value| {
                state
                    .get("unsure_reply")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(UNSURE_REPLY)
                    .to_string()
            })),
        },
    ];

    let edges = vec![
        Edge {
            src: "search".to_string(),
            dst: "answer".to_string(),
            when: Some(Arc::new(|s: &Value| {
                s.get("found").and_then(Value::as_bool).unwrap_or(false)
            })),
            counter: None,
            on: EdgeOn::Ok,
        },
        Edge {
            src: "search".to_string(),
            dst: "rewrite".to_string(),
            when: Some(Arc::new(|s: &Value| {
                s.get("rewrites").and_then(Value::as_u64).unwrap_or(0) < REWRITES as u64
                    && !short_query(s)
            })),
            counter: None,
            on: EdgeOn::Ok,
        },
        Edge {
            src: "search".to_string(),
            dst: "answer".to_string(),
            when: None,
            counter: None,
            on: EdgeOn::Ok,
        },
        Edge {
            src: "search".to_string(),
            dst: "answer".to_string(),
            when: None,
            counter: None,
            on: EdgeOn::Error,
        },
        Edge {
            src: "rewrite".to_string(),
            dst: "search".to_string(),
            when: None,
            counter: Some("rewrites".to_string()),
            on: EdgeOn::Ok,
        },
        Edge {
            src: "answer".to_string(),
            dst: "check".to_string(),
            when: None,
            counter: None,
            on: EdgeOn::Ok,
        },
        Edge {
            src: "check".to_string(),
            dst: "send".to_string(),
            when: Some(Arc::new(|s: &Value| {
                s.get("ok").and_then(Value::as_bool).unwrap_or(false)
            })),
            counter: None,
            on: EdgeOn::Ok,
        },
        Edge {
            src: "check".to_string(),
            dst: "answer".to_string(),
            when: None,
            counter: Some("revisions".to_string()),
            on: EdgeOn::Ok,
        },
        Edge {
            src: "check".to_string(),
            dst: "safe_answer".to_string(),
            when: None,
            counter: None,
            on: EdgeOn::Ok,
        },
        Edge {
            src: "check".to_string(),
            dst: "send_fixed".to_string(),
            when: None,
            counter: None,
            on: EdgeOn::Error,
        },
        Edge {
            src: "safe_answer".to_string(),
            dst: "check_safe".to_string(),
            when: None,
            counter: None,
            on: EdgeOn::Ok,
        },
        Edge {
            src: "check_safe".to_string(),
            dst: "send".to_string(),
            when: Some(Arc::new(|s: &Value| {
                s.get("ok").and_then(Value::as_bool).unwrap_or(false)
            })),
            counter: None,
            on: EdgeOn::Ok,
        },
        Edge {
            src: "check_safe".to_string(),
            dst: "send_fixed".to_string(),
            when: None,
            counter: None,
            on: EdgeOn::Ok,
        },
        Edge {
            src: "check_safe".to_string(),
            dst: "send_fixed".to_string(),
            when: None,
            counter: None,
            on: EdgeOn::Error,
        },
    ];

    let spec = TurnGraphSpec {
        name: "knowledge_answer".to_string(),
        initial_state,
        state_fields,
        start: "search".to_string(),
        nodes,
        edges,
        counters,
        max_nodes: MAX_NODES,
        active: None,
    };

    if let Err(err) = core_context::validate_turn_graph(&spec) {
        tracing::error!("knowledge_answer turn graph failed H3 validation: {err}");
    }
    spec
}
