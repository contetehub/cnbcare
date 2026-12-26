//! Structural validation rules for every harness graph (`TurnGraphSpec` and `CaseSpec`).
//!
//! Enforces rule H3: node IDs are valid and unique, edges name existing nodes, counters have
//! caps and exist in state fields, at most one conditionless error edge per node, and every
//! back edge carries a bounded counter so no loop can run forever.

use std::collections::{BTreeMap, HashSet};

use agent_proto::{CaseSpec, Edge, EdgeOn, TriggerKind, TurnGraphSpec, TurnStep};
use chrono::Duration;

/// Matches `[a-z][a-z0-9_]{0,63}`.
pub fn valid_graph_name(name: &str) -> bool {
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

pub fn check_graph(
    where_label: &str,
    order: &[String],
    start: &str,
    edges: &[Edge],
    counters: &BTreeMap<String, usize>,
    fields: &[String],
) -> anyhow::Result<()> {
    if order.is_empty() {
        anyhow::bail!("{where_label}: node ids must be present and unique");
    }
    let unique_nodes: HashSet<&str> = order.iter().map(String::as_str).collect();
    if unique_nodes.len() != order.len() {
        anyhow::bail!("{where_label}: node ids must be present and unique");
    }

    let bad_ids: Vec<&str> = order
        .iter()
        .map(String::as_str)
        .filter(|id| !valid_graph_name(id))
        .collect();
    if !bad_ids.is_empty() {
        anyhow::bail!("{where_label}: invalid node id(s) {}", bad_ids.join(", "));
    }

    if !unique_nodes.contains(start) {
        anyhow::bail!("{where_label}: start node {start} is not a node");
    }

    let field_set: HashSet<&str> = fields.iter().map(String::as_str).collect();
    let unknown_counters: Vec<&str> = counters
        .keys()
        .map(String::as_str)
        .filter(|name| !field_set.contains(name))
        .collect();
    if !unknown_counters.is_empty() {
        anyhow::bail!(
            "{where_label}: counter(s) not in the state: {}",
            unknown_counters.join(", ")
        );
    }

    let mut error_srcs: HashSet<&str> = HashSet::new();
    for edge in edges {
        if edge.on == EdgeOn::Error && !error_srcs.insert(edge.src.as_str()) {
            anyhow::bail!("{where_label}: one error edge per node at most");
        }
    }

    for edge in edges {
        let at = format!("{where_label}, edge {} -> {}", edge.src, edge.dst);
        if edge.on == EdgeOn::Error && edge.when.is_some() {
            anyhow::bail!("{at}: an error edge has no condition");
        }
        let Some(src_idx) = order.iter().position(|n| n == &edge.src) else {
            anyhow::bail!("{at}: names a node that is not there");
        };
        let Some(dst_idx) = order.iter().position(|n| n == &edge.dst) else {
            anyhow::bail!("{at}: names a node that is not there");
        };
        if let Some(counter) = edge.counter.as_deref() {
            if !counters.contains_key(counter) {
                anyhow::bail!("{at}: counter {counter} has no cap");
            }
        }
        if dst_idx <= src_idx && edge.counter.is_none() {
            anyhow::bail!("{at}: goes back, so it needs a counter with a cap");
        }
    }

    Ok(())
}

pub fn check_turn_graph_spec(spec: &TurnGraphSpec) -> anyhow::Result<()> {
    let where_label = format!("turn graph {}", spec.name);
    if !valid_graph_name(&spec.name) {
        anyhow::bail!("{where_label}: use a-z, 0-9 and _, starting with a letter");
    }
    if spec.max_nodes < 1 || spec.counters.values().any(|&cap| cap < 1) {
        anyhow::bail!("{where_label}: max_nodes and counter caps must be at least 1");
    }

    let order: Vec<String> = spec.nodes.iter().map(|n| n.id().to_string()).collect();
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
                    anyhow::bail!("{where_label}: send step {id} ends the turn, it has no edges");
                }
            }
            TurnStep::Model { id, max_steps, .. } => {
                if *max_steps < 1 {
                    anyhow::bail!("{where_label}: model step {id} needs max_steps of at least 1");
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
            if reaches.contains(edge.dst.as_str()) && !reaches.contains(edge.src.as_str()) {
                reaches.insert(edge.src.as_str());
                grew = true;
            }
        }
    }

    let stuck: Vec<&str> = order
        .iter()
        .map(String::as_str)
        .filter(|id| !reaches.contains(id))
        .collect();
    if !stuck.is_empty() {
        anyhow::bail!(
            "{where_label}: node(s) {} cannot reach a send step",
            stuck.join(", ")
        );
    }

    Ok(())
}

pub fn check_case_spec(spec: &CaseSpec) -> anyhow::Result<()> {
    let where_label = format!("case {}", spec.kind);
    if !valid_graph_name(&spec.kind) {
        anyhow::bail!(
            "case kind {:?}: use a-z, 0-9 and _, starting with a letter",
            spec.kind
        );
    }
    if spec.triggers.is_empty() {
        anyhow::bail!("{where_label}: needs at least one trigger");
    }
    for trigger in &spec.triggers {
        let has_event = trigger.event.as_deref().is_some_and(|e| !e.is_empty());
        if (trigger.kind == TriggerKind::Event) != has_event {
            anyhow::bail!(
                "{where_label}: an event trigger names its event, and only an event trigger does"
            );
        }
    }
    if spec.stop.max_turns < 1 || spec.stop.max_proactive < 0 || spec.stop.max_age <= Duration::zero()
    {
        anyhow::bail!(
            "{where_label}: max_turns must be at least 1, max_proactive not negative, max_age positive"
        );
    }
    let bad_caps: Vec<&str> = spec
        .stop
        .counters
        .iter()
        .filter(|(_, &cap)| cap < 1)
        .map(|(name, _)| name.as_str())
        .collect();
    if !bad_caps.is_empty() {
        anyhow::bail!(
            "{where_label}: counter caps must be at least 1: {}",
            bad_caps.join(", ")
        );
    }
    if spec.budget.per_person_per_day < 1 {
        anyhow::bail!("{where_label}: per_person_per_day must be at least 1");
    }

    let order: Vec<String> = spec.nodes.iter().map(|n| n.id().to_string()).collect();
    let counters: BTreeMap<String, usize> = spec
        .stop
        .counters
        .iter()
        .map(|(k, &v)| (k.clone(), v as usize))
        .collect();
    check_graph(
        &where_label,
        &order,
        &spec.start,
        &spec.edges,
        &counters,
        &spec.state_fields,
    )?;

    Ok(())
}
