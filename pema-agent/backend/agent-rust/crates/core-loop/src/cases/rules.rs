//! Pure rules of a case: what blocks the next node, and how a decision or error transitions a record.

use agent_proto::{
    CaseDecision, CaseNode, CaseRecord, CaseSpec, CaseStatus, Edge, EdgeOn, WaitFor,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Starts the text the engine gives the agent for a case's turn: the harness's words, not the customer's.
pub const CASE_MARK: &str = "[Case";

/// The message id of a case's turn is `case:<id>:<turn>`.
pub const TURN_PREFIX: &str = "case:";

pub const MAX_REASON_CHARS: usize = 300;

/// Why the next node of a case may not run.
/// With `retry_at`, the case waits until then; without, it stops.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseBlock {
    pub reason: String,
    pub retry_at: Option<DateTime<Utc>>,
}

impl CaseBlock {
    pub fn stop(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            retry_at: None,
        }
    }

    pub fn retry(reason: impl Into<String>, retry_at: Option<DateTime<Utc>>) -> Self {
        Self {
            reason: reason.into(),
            retry_at,
        }
    }
}

pub fn turn_message_id(case_id: i64, turn: i32) -> String {
    format!("{TURN_PREFIX}{case_id}:{turn}")
}

/// Parses `(case_id, turn)` from a case turn message id (`case:<id>:<turn>`),
/// returning `None` for any other message id (e.g. a customer's own message or a test turn).
pub fn parse_turn_message_id(message_id: Option<&str>) -> Option<(i64, i32)> {
    let raw = message_id?;
    let rest = raw.strip_prefix(TURN_PREFIX)?;
    let mut parts = rest.split(':');
    let first = parts.next()?;
    let second = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if first.is_empty()
        || second.is_empty()
        || !first.bytes().all(|b| b.is_ascii_digit())
        || !second.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let case_id = first.parse::<i64>().ok()?;
    let turn = second.parse::<i32>().ok()?;
    Some((case_id, turn))
}

pub fn validate_decision(decision: &CaseDecision) -> anyhow::Result<()> {
    if decision.done.is_some() && decision.stop.is_some() {
        anyhow::bail!("a decision is done or stopped, not both");
    }
    let ends = decision.done.is_some() || decision.stop.is_some();
    if ends && (decision.wait_for.is_some() || decision.next.is_some()) {
        anyhow::bail!("a decision that ends the case neither waits nor moves on");
    }
    if decision.wait_for == Some(WaitFor::Clock) && decision.wake_at.is_none() {
        anyhow::bail!("waiting for the clock needs wake_at");
    }
    if decision.wake_at.is_some() && decision.wait_for.is_none() {
        anyhow::bail!("wake_at needs wait_for");
    }
    Ok(())
}

pub fn decision_to_json(decision: &CaseDecision) -> Value {
    serde_json::to_value(decision).unwrap_or(Value::Null)
}

pub fn decision_from_json(data: &Value) -> Option<CaseDecision> {
    let decision: CaseDecision = serde_json::from_value(data.clone()).ok()?;
    validate_decision(&decision).ok()?;
    Some(decision)
}

#[allow(clippy::too_many_arguments)]
pub fn new_record(
    spec: &CaseSpec,
    tenant_id: &str,
    agent: &str,
    plugin: &str,
    key: &str,
    channel: &str,
    conversation_id: &str,
    user_id: &str,
    session_id: &str,
    state: Value,
    now: DateTime<Utc>,
) -> CaseRecord {
    let goal = (spec.goal)(&state);
    CaseRecord {
        id: 0,
        tenant_id: tenant_id.to_string(),
        agent: agent.to_string(),
        plugin: plugin.to_string(),
        kind: spec.kind.clone(),
        key: key.to_string(),
        channel: channel.to_string(),
        conversation_id: conversation_id.to_string(),
        user_id: user_id.to_string(),
        session_id: session_id.to_string(),
        goal,
        status: CaseStatus::Open,
        node: spec.start.clone(),
        state,
        wait_for: None,
        wake_at: None,
        deadline: Some(now + spec.stop.max_age),
        turns: 0,
        proactive_sent: 0,
        end_reason: None,
        version: 0,
        created_at: now,
        updated_at: now,
        closed_at: None,
        pending: None,
    }
}

/// Checks whether the record's next node may run now.
/// `per_person_per_day` (agent setting) can only lower, never raise, the spec's own budget.
/// `next_day` is when the person's local day starts again (used as `retry_at` on daily cap).
#[allow(clippy::too_many_arguments)]
pub fn blocked(
    spec: &CaseSpec,
    record: &CaseRecord,
    now: DateTime<Utc>,
    enabled: bool,
    sent_to_person_today: i32,
    per_person_per_day: Option<i32>,
    next_day: Option<DateTime<Utc>>,
) -> Option<CaseBlock> {
    if !enabled {
        return Some(CaseBlock::stop("disabled"));
    }
    if !record.status.is_live() {
        return Some(CaseBlock::stop("closed"));
    }
    if record.deadline.is_some_and(|d| now >= d) {
        return Some(CaseBlock::stop("expired"));
    }
    let Some(node) = find_case_node(spec, &record.node) else {
        return Some(CaseBlock::stop(format!("no node {}", record.node)));
    };
    for (name, &cap) in &spec.stop.counters {
        let count = read_state_counter(&record.state, name);
        if count >= cap as i64 {
            return Some(CaseBlock::stop(format!("{name} reached {cap}")));
        }
    }
    if !matches!(node, CaseNode::Turn { .. }) {
        return None;
    }
    if record.turns >= spec.stop.max_turns {
        return Some(CaseBlock::stop("max_turns"));
    }
    if record.proactive_sent >= spec.stop.max_proactive {
        return Some(CaseBlock::stop("max_proactive"));
    }
    let mut cap = spec.budget.per_person_per_day;
    if let Some(setting_cap) = per_person_per_day {
        cap = cap.min(setting_cap);
    }
    if sent_to_person_today >= cap {
        return Some(CaseBlock::retry("person_daily_cap", next_day));
    }
    None
}

/// Computes the next `CaseRecord` after `record.node` ran and produced `decision`.
pub fn apply(
    spec: &CaseSpec,
    record: &CaseRecord,
    decision: &CaseDecision,
    now: DateTime<Utc>,
) -> anyhow::Result<CaseRecord> {
    validate_decision(decision)?;

    let ran = find_case_node(spec, &record.node);
    let mut merged_state = merge_state(&record.state, &decision.patch);
    let goal = (spec.goal)(&merged_state);

    if let Some(stop_reason) = &decision.stop {
        return Ok(end_record(
            record,
            CaseStatus::Stopped,
            stop_reason,
            now,
            merged_state,
            goal,
        ));
    }
    if let Some(done_reason) = &decision.done {
        return Ok(end_record(
            record,
            CaseStatus::Done,
            done_reason,
            now,
            merged_state,
            goal,
        ));
    }

    let edge = select_ok_edge(spec, &record.node, &merged_state, decision.next.as_deref())?;
    let Some(edge) = edge else {
        return Ok(end_record(
            record,
            CaseStatus::Done,
            "end of the graph",
            now,
            merged_state,
            goal,
        ));
    };

    if let Some(counter) = edge.counter.as_deref() {
        let count = increment_state_counter(&mut merged_state, counter);
        if let Some(&cap) = spec.stop.counters.get(counter) {
            if count >= cap as i64 {
                return Ok(end_record(
                    record,
                    CaseStatus::Stopped,
                    &format!("{counter} reached {cap}"),
                    now,
                    merged_state,
                    goal,
                ));
            }
        }
    }

    let mut wait_for = decision.wait_for;
    let mut wake_at = decision.wake_at;
    if wait_for.is_none() {
        if let Some(CaseNode::Turn { look_again, .. }) = ran {
            wait_for = Some(WaitFor::Customer);
            if wake_at.is_none() {
                if let Some(delay) = look_again {
                    wake_at = Some(now + *delay);
                }
            }
        }
    }

    if let (Some(w), Some(deadline)) = (wake_at, record.deadline) {
        wake_at = Some(w.min(deadline));
    }

    let status = if wait_for.is_none() {
        CaseStatus::Open
    } else {
        CaseStatus::Waiting
    };

    let mut next_rec = record.clone();
    next_rec.node = edge.dst.clone();
    next_rec.state = merged_state;
    next_rec.goal = goal;
    next_rec.status = status;
    next_rec.wait_for = wait_for;
    next_rec.wake_at = wake_at;
    next_rec.updated_at = now;
    Ok(next_rec)
}

/// Computes the next `CaseRecord` after `record.node` failed with an error: waits for the
/// clock until `retry_at` (clamped to `record.deadline`), advancing along the node's error
/// edge if present (and enforcing its counter cap).
pub fn after_error(
    spec: &CaseSpec,
    record: &CaseRecord,
    retry_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> CaseRecord {
    let error_edge = spec
        .edges
        .iter()
        .find(|e| e.src == record.node && e.on == EdgeOn::Error);

    let mut node = record.node.clone();
    let mut state = record.state.clone();

    if let Some(edge) = error_edge {
        node = edge.dst.clone();
        if let Some(counter) = edge.counter.as_deref() {
            let count = increment_state_counter(&mut state, counter);
            if let Some(&cap) = spec.stop.counters.get(counter) {
                if count >= cap as i64 {
                    return end_record(
                        record,
                        CaseStatus::Stopped,
                        &format!("{counter} reached {cap}"),
                        now,
                        state,
                        record.goal.clone(),
                    );
                }
            }
        }
    }

    let wake_at = match record.deadline {
        Some(deadline) => retry_at.min(deadline),
        None => retry_at,
    };

    let mut next_rec = record.clone();
    next_rec.node = node;
    next_rec.state = state;
    next_rec.status = CaseStatus::Waiting;
    next_rec.wait_for = Some(WaitFor::Clock);
    next_rec.wake_at = Some(wake_at);
    next_rec.updated_at = now;
    next_rec
}

/// Builds the harness-authored turn prompt for a case's `TurnNode`.
pub fn turn_text(spec: &CaseSpec, record: &CaseRecord, instruction: &str) -> String {
    let verify = (spec.verify)(&record.state);
    format!(
        "{CASE_MARK} · {}] Goal: {}\n\
         How to check it: {verify}\n\
         This step: {instruction}\n\
         When the goal is reached, call case_done and say how you know. To come back to this later, call \
         case_wait_until (when the customer answers, or at a time). Otherwise the case waits for the \
         customer.",
        spec.kind, record.goal
    )
}

pub fn turn_text_for_node(
    spec: &CaseSpec,
    record: &CaseRecord,
    node: &CaseNode,
    now: DateTime<Utc>,
) -> Option<String> {
    match node {
        CaseNode::Turn { instruction, .. } => {
            let step_text = instruction(&record.state, now);
            Some(turn_text(spec, record, &step_text))
        }
        CaseNode::Code { .. } => None,
    }
}

fn find_case_node<'a>(spec: &'a CaseSpec, node_id: &str) -> Option<&'a CaseNode> {
    spec.nodes.iter().find(|n| n.id() == node_id)
}

fn select_ok_edge<'a>(
    spec: &'a CaseSpec,
    ran: &str,
    state: &Value,
    chosen: Option<&str>,
) -> anyhow::Result<Option<&'a Edge>> {
    let ok_edges: Vec<&Edge> = spec
        .edges
        .iter()
        .filter(|e| e.src == ran && e.on == EdgeOn::Ok)
        .collect();

    if let Some(dst) = chosen {
        let found = ok_edges.into_iter().find(|e| e.dst == dst);
        if found.is_none() {
            anyhow::bail!("case {}: no edge {ran} -> {dst}", spec.kind);
        }
        return Ok(found);
    }

    Ok(ok_edges
        .into_iter()
        .find(|e| e.when.as_ref().map_or(true, |pred| pred(state))))
}

fn merge_state(base: &Value, patch: &Map<String, Value>) -> Value {
    let mut obj = match base {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    for (k, v) in patch {
        obj.insert(k.clone(), v.clone());
    }
    Value::Object(obj)
}

fn read_state_counter(state: &Value, name: &str) -> i64 {
    state
        .get(name)
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
        })
        .unwrap_or(0)
}

fn increment_state_counter(state: &mut Value, name: &str) -> i64 {
    let next = read_state_counter(state, name) + 1;
    if !state.is_object() {
        *state = Value::Object(Map::new());
    }
    if let Some(obj) = state.as_object_mut() {
        obj.insert(name.to_string(), Value::from(next));
    }
    next
}

fn end_record(
    record: &CaseRecord,
    status: CaseStatus,
    reason: &str,
    now: DateTime<Utc>,
    state: Value,
    goal: String,
) -> CaseRecord {
    let trimmed: String = reason.trim().chars().take(MAX_REASON_CHARS).collect();
    let final_reason = if trimmed.is_empty() {
        status.as_str().to_string()
    } else {
        trimmed
    };
    let mut next_rec = record.clone();
    next_rec.status = status;
    next_rec.end_reason = Some(final_reason);
    next_rec.wait_for = None;
    next_rec.wake_at = None;
    next_rec.closed_at = Some(now);
    next_rec.updated_at = now;
    next_rec.state = state;
    next_rec.goal = goal;
    next_rec
}
