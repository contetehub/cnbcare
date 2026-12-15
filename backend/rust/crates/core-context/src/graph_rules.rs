//! Static graph validation rules shared by turn graphs and case graphs (Rule H3).
//!
//! Guarantees at construction/registration time that:
//! - Node IDs match `[a-z][a-z0-9_]{0,63}` and are unique.
//! - `start` is a declared node.
//! - Counter names exist in the state's declared fields and have positive caps (`>= 1`).
//! - At most one `error` edge exists per source node, and `error` edges carry no `when` condition.
//! - Every edge names declared `src` and `dst` nodes.
//! - Every backward edge (`index(dst) <= index(src)`) carries a counter with a positive cap,
//!   ensuring no loop can run forever (H3).

use std::collections::{BTreeMap, HashMap, HashSet};

use agent_proto::{CaseSpec, Edge, EdgeOn, TriggerKind, TurnGraphSpec, TurnStep};
use chrono::Duration;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct GraphValidationError(pub String);

/// Trait for counter cap integer types (`usize` in `TurnGraphSpec`, `i32` in `CaseSpec`).
pub trait CounterCap: Copy {
    fn is_positive(self) -> bool;
}

impl CounterCap for usize {
    fn is_positive(self) -> bool {
        self >= 1
    }
}

impl CounterCap for u32 {
    fn is_positive(self) -> bool {
        self >= 1
    }
}

impl CounterCap for u64 {
    fn is_positive(self) -> bool {
        self >= 1
    }
}

impl CounterCap for i32 {
    fn is_positive(self) -> bool {
        self >= 1
    }
}

impl CounterCap for i64 {
    fn is_positive(self) -> bool {
        self >= 1
    }
}

impl CounterCap for isize {
    fn is_positive(self) -> bool {
        self >= 1
    }
}

/// Checks whether `name` matches `^[a-z][a-z0-9_]{0,63}$`.
pub fn is_valid_graph_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !bytes[0].is_ascii_lowercase() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}

/// Validates the common H3 invariants of any harness graph (`TurnGraphSpec` or `CaseSpec`).
pub fn check_graph<S1, S2, V>(
    where_label: &str,
    order: &[S1],
    start: &str,
    edges: &[Edge],
    counters: &BTreeMap<String, V>,
    fields: &[S2],
) -> Result<(), GraphValidationError>
where
    S1: AsRef<str>,
    S2: AsRef<str>,
    V: CounterCap,
{
    if order.is_empty() {
        return Err(GraphValidationError(format!(
            "{where_label}: node ids must be present and unique"
        )));
    }

    let mut index_by_id: HashMap<&str, usize> = HashMap::with_capacity(order.len());
    for (idx, id) in order.iter().enumerate() {
        let s = id.as_ref();
        if index_by_id.insert(s, idx).is_some() {
            return Err(GraphValidationError(format!(
                "{where_label}: node ids must be present and unique"
            )));
        }
    }

    let bad_ids: Vec<&str> = order
        .iter()
        .map(AsRef::as_ref)
        .filter(|id| !is_valid_graph_name(id))
        .collect();
    if !bad_ids.is_empty() {
        return Err(GraphValidationError(format!(
            "{where_label}: invalid node id(s) {}",
            bad_ids.join(", ")
        )));
    }

    if !index_by_id.contains_key(start) {
        return Err(GraphValidationError(format!(
            "{where_label}: start node {start} is not a node"
        )));
    }

    let field_set: HashSet<&str> = fields.iter().map(AsRef::as_ref).collect();
    let unknown_counters: Vec<&str> = counters
        .keys()
        .map(String::as_str)
        .filter(|name| !field_set.contains(*name))
        .collect();
    if !unknown_counters.is_empty() {
        return Err(GraphValidationError(format!(
            "{where_label}: counter(s) not in the state: {}",
            unknown_counters.join(", ")
        )));
    }

    let non_positive: Vec<&str> = counters
        .iter()
        .filter(|(_, cap)| !cap.is_positive())
        .map(|(name, _)| name.as_str())
        .collect();
    if !non_positive.is_empty() {
        return Err(GraphValidationError(format!(
            "{where_label}: counter caps must be at least 1: {}",
            non_positive.join(", ")
        )));
    }

    let mut error_sources: HashSet<&str> = HashSet::new();
    for edge in edges {
        if edge.on == EdgeOn::Error && !error_sources.insert(edge.src.as_str()) {
            return Err(GraphValidationError(format!(
                "{where_label}: one error edge per node at most"
            )));
        }
    }

    for edge in edges {
        let at = format!("{where_label}, edge {} -> {}", edge.src, edge.dst);
        if edge.on == EdgeOn::Error && edge.when.is_some() {
            return Err(GraphValidationError(format!(
                "{at}: an error edge has no condition"
            )));
        }
        let Some(&src_idx) = index_by_id.get(edge.src.as_str()) else {
            return Err(GraphValidationError(format!(
                "{at}: names a node that is not there"
            )));
        };
        let Some(&dst_idx) = index_by_id.get(edge.dst.as_str()) else {
            return Err(GraphValidationError(format!(
                "{at}: names a node that is not there"
            )));
        };
        if let Some(ref counter) = edge.counter {
            match counters.get(counter) {
                None => {
                    return Err(GraphValidationError(format!(
                        "{at}: counter {counter} has no cap"
                    )));
                }
                Some(cap) if !cap.is_positive() => {
                    return Err(GraphValidationError(format!(
                        "{at}: counter {counter} cap must be positive"
                    )));
                }
                Some(_) => {}
            }
        }
        if dst_idx <= src_idx && edge.counter.is_none() {
            return Err(GraphValidationError(format!(
                "{at}: goes back, so it needs a counter with a cap"
            )));
        }
    }

    Ok(())
}

/// Validates a `TurnGraphSpec` according to Rule H3:
/// - Valid graph name, `max_nodes >= 1`, positive counter caps.
/// - Passes `check_graph`.
/// - `Send` nodes have no outgoing edges.
/// - `Model` nodes have `max_steps >= 1`.
/// - Every declared node can reach at least one `Send` node.
pub fn validate_turn_graph(spec: &TurnGraphSpec) -> Result<(), GraphValidationError> {
    let where_label = format!("turn graph {}", spec.name);
    if !is_valid_graph_name(&spec.name) {
        return Err(GraphValidationError(format!(
            "{where_label}: use a-z, 0-9 and _, starting with a letter"
        )));
    }
    if spec.max_nodes < 1 || spec.counters.values().any(|&cap| cap < 1) {
        return Err(GraphValidationError(format!(
            "{where_label}: max_nodes and counter caps must be at least 1"
        )));
    }

    let order: Vec<&str> = spec.nodes.iter().map(TurnStep::id).collect();
    check_graph(
        &where_label,
        &order,
        &spec.start,
        &spec.edges,
        &spec.counters,
        &spec.state_fields,
    )?;

    for node in &spec.nodes {
        match node {
            TurnStep::Send { id, .. } => {
                if spec.edges.iter().any(|e| e.src == *id) {
                    return Err(GraphValidationError(format!(
                        "{where_label}: send step {id} ends the turn, it has no edges"
                    )));
                }
            }
            TurnStep::Model { id, max_steps, .. } => {
                if *max_steps < 1 {
                    return Err(GraphValidationError(format!(
                        "{where_label}: model step {id} needs max_steps of at least 1"
                    )));
                }
            }
            TurnStep::Code { .. } => {}
        }
    }

    let mut reaches: HashSet<&str> = spec
        .nodes
        .iter()
        .filter_map(|n| match n {
            TurnStep::Send { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();

    let mut grew = true;
    while grew {
        grew = false;
        for edge in &spec.edges {
            if reaches.contains(edge.dst.as_str()) && reaches.insert(edge.src.as_str()) {
                grew = true;
            }
        }
    }

    let stuck: Vec<&str> = order
        .iter()
        .copied()
        .filter(|id| !reaches.contains(*id))
        .collect();
    if !stuck.is_empty() {
        return Err(GraphValidationError(format!(
            "{where_label}: node(s) {} cannot reach a send step",
            stuck.join(", ")
        )));
    }

    Ok(())
}

/// Validates a `CaseSpec` according to Rule H3:
/// - Valid case `kind` matching `[a-z][a-z0-9_]{0,63}`.
/// - At least one valid `Trigger` (`Event` triggers must name a non-empty event; non-`Event` triggers must not).
/// - Valid `StopRules` (`max_turns >= 1`, `max_proactive >= 0`, `max_age > 0`, positive counter caps).
/// - Valid `Budget` (`per_person_per_day >= 1`).
/// - Passes `check_graph`.
pub fn validate_case_spec(spec: &CaseSpec) -> Result<(), GraphValidationError> {
    if !is_valid_graph_name(&spec.kind) {
        return Err(GraphValidationError(format!(
            "case kind {:?}: use a-z, 0-9 and _, starting with a letter",
            spec.kind
        )));
    }
    let where_label = format!("case {}", spec.kind);
    if spec.triggers.is_empty() {
        return Err(GraphValidationError(format!(
            "{where_label}: needs at least one trigger"
        )));
    }
    for trigger in &spec.triggers {
        let is_event = trigger.kind == TriggerKind::Event;
        let has_event = trigger.event.as_deref().is_some_and(|e| !e.is_empty());
        if is_event != has_event {
            return Err(GraphValidationError(format!(
                "{where_label}: an event trigger names its event, and only an event trigger does"
            )));
        }
    }
    if spec.stop.max_turns < 1
        || spec.stop.max_proactive < 0
        || spec.stop.max_age <= Duration::zero()
    {
        return Err(GraphValidationError(format!(
            "{where_label}: max_turns must be at least 1, max_proactive not negative, max_age positive"
        )));
    }
    if spec.budget.per_person_per_day < 1 {
        return Err(GraphValidationError(format!(
            "{where_label}: per_person_per_day must be at least 1"
        )));
    }

    let order: Vec<&str> = spec.nodes.iter().map(|n| n.id()).collect();
    check_graph(
        &where_label,
        &order,
        &spec.start,
        &spec.edges,
        &spec.stop.counters,
        &spec.state_fields,
    )
}
