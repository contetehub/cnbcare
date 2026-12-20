//! Judging search candidates with the cross-plugin JEV `JudgeService` (`ctx.services.judge()`).
//! Never fails a search: if JEV is disabled, unavailable, slow, or returns malformed data,
//! the original ranked hits pass through with an explanatory Vietnamese note.

use std::sync::Arc;
use std::time::Instant;

use agent_proto::JudgeService;
use serde_json::{json, Map, Value};

use crate::models::Hit;
use crate::text::truncate_chars;

pub const JUDGED: usize = 10;
pub const PASSAGE_CHARS: usize = 6000;
pub const DEFAULT_LEVEL: &str = "medium";
pub const KEEP_SHARE: f64 = 0.20;
pub const RANK: &str = "ranks_top";
pub const NOT_ON: &str = "Plugin Jev chưa bật: lượt này dùng kết quả chưa lọc.";

pub fn level_floor(level: &str) -> f64 {
    match level {
        "strict" => 0.30,
        "loose" => 0.05,
        _ => 0.10,
    }
}

pub fn default_questions() -> Map<String, Value> {
    let mut map = Map::new();
    map.insert(
        RANK.to_string(),
        json!({
            "type": "noul",
            "instructions": "Should this passage be ranked top for the customer's question, as an answer from the business's own knowledge base?",
            "criteria": {
                "true": "It directly states what the question needs (a fact, a price, a duration, a condition, a step, or an explanation or way to handle the very problem asked about), and it is about the topic, service or product being asked about",
                "false": "It only shares words or a general topic, or it is about a different service, product or problem, or it answers a different question"
            }
        }),
    );
    map
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JudgeReason {
    Kept,
    Weak,
    NoEvidence,
}

impl JudgeReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Kept => "kept",
            Self::Weak => "weak",
            Self::NoEvidence => "no_evidence",
        }
    }
}

#[derive(Clone)]
pub struct JudgePlan {
    pub service: Option<Arc<dyn JudgeService>>,
    pub level: String,
    pub timeout_s: f64,
    pub questions: Map<String, Value>,
}

impl JudgePlan {
    pub fn new(service: Option<Arc<dyn JudgeService>>, level: String, timeout_s: f64) -> Self {
        Self {
            service,
            level,
            timeout_s,
            questions: default_questions(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Verdict {
    pub hit: Hit,
    pub ranks: f64,
    pub reason: JudgeReason,
}

impl Verdict {
    pub fn kept(&self) -> bool {
        self.reason == JudgeReason::Kept
    }
}

#[derive(Debug, Clone)]
pub struct JudgeOutcome {
    pub kept: Vec<Hit>,
    pub verdicts: Vec<Verdict>,
    pub ms: f64,
    pub note: Option<String>,
}

impl JudgeOutcome {
    pub fn judged(&self) -> bool {
        self.note.is_none()
    }
}

pub fn reasons(ranks: &[f64], level: &str) -> Vec<JudgeReason> {
    let best = ranks.iter().copied().reduce(f64::max).unwrap_or(0.0);
    if best < level_floor(level) {
        return vec![JudgeReason::NoEvidence; ranks.len()];
    }
    let threshold = KEEP_SHARE * best;
    ranks
        .iter()
        .map(|&r| {
            if r >= threshold {
                JudgeReason::Kept
            } else {
                JudgeReason::Weak
            }
        })
        .collect()
}

pub fn state_of(question: &str, variants: &[String], hit: &Hit) -> String {
    let asked = format!("Customer question: {question}");
    let others = if variants.is_empty() {
        String::new()
    } else {
        format!(
            "\nOther ways the customer may have asked it: {}",
            variants.join("; ")
        )
    };
    let where_str = format!("document: {}; section: {}", hit.source_title, hit.chunk.path);
    let body = truncate_chars(&hit.chunk.body, PASSAGE_CHARS);
    format!("{asked}{others}\n\nPassage ({where_str}):\n{body}")
}

/// Evaluates `hits` via JEV `JudgeService`. Never errors: falls back to unjudged `hits`.
pub async fn judge_hits(
    plan: &JudgePlan,
    question: &str,
    variants: &[String],
    hits: &[Hit],
) -> JudgeOutcome {
    if hits.is_empty() {
        return JudgeOutcome {
            kept: Vec::new(),
            verdicts: Vec::new(),
            ms: 0.0,
            note: None,
        };
    }

    let started = Instant::now();
    let passed = |note: String| JudgeOutcome {
        kept: hits.to_vec(),
        verdicts: Vec::new(),
        ms: started.elapsed().as_secs_f64() * 1000.0,
        note: Some(note),
    };

    let Some(service) = &plan.service else {
        return passed(NOT_ON.to_string());
    };

    let states: Vec<Value> = hits
        .iter()
        .map(|hit| Value::String(state_of(question, variants, hit)))
        .collect();

    let answers = match service.ask(&states, &plan.questions, plan.timeout_s).await {
        Ok(ans) => ans,
        Err(err) => {
            return passed(format!(
                "Bộ chấm Jev không dùng được: {} Lượt này dùng kết quả chưa lọc.",
                err.0
            ));
        }
    };

    let mut ranks = Vec::with_capacity(answers.len());
    for answer in &answers {
        let Some(score) = answer
            .get(RANK)
            .and_then(|v| v.get("noul"))
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
        else {
            return passed(
                "Bộ chấm Jev trả về dữ liệu lạ: lượt này dùng kết quả chưa lọc.".to_string(),
            );
        };
        ranks.push(score);
    }

    if ranks.len() != hits.len() {
        return passed(
            "Bộ chấm Jev trả về thiếu kết quả: lượt này dùng kết quả chưa lọc.".to_string(),
        );
    }

    let judge_reasons = reasons(&ranks, &plan.level);
    let verdicts: Vec<Verdict> = hits
        .iter()
        .zip(ranks.into_iter())
        .zip(judge_reasons.into_iter())
        .map(|((hit, rank), reason)| Verdict {
            hit: hit.clone(),
            ranks: rank,
            reason,
        })
        .collect();

    let mut kept_verdicts: Vec<&Verdict> = verdicts.iter().filter(|v| v.kept()).collect();
    kept_verdicts.sort_by(|a, b| b.ranks.total_cmp(&a.ranks));
    let kept: Vec<Hit> = kept_verdicts
        .into_iter()
        .map(|v| v.hit.with_score(v.ranks))
        .collect();

    JudgeOutcome {
        kept,
        verdicts,
        ms: started.elapsed().as_secs_f64() * 1000.0,
        note: None,
    }
}
