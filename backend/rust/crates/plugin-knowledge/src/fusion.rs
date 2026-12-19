//! Merging vector and keyword candidate lists (`vector_first`) and multi-query
//! Reciprocal Rank Fusion (`rank_fusion`). Pure functions, no I/O.

use std::collections::{HashMap, HashSet};

use crate::models::Hit;

/// A keyword-only chunk scores at most this share of the weakest vector chunk.
pub const KEYWORD_SHARE: f64 = 0.5;

/// Reciprocal Rank Fusion constant.
pub const RRF_K: f64 = 60.0;

/// Vector chunks in their order, followed by unseen keyword chunks scored below
/// the weakest vector chunk (`KEYWORD_SHARE * min_vector / (rank + 1)`).
pub fn vector_first(vector: &[Hit], keyword: &[Hit]) -> Vec<Hit> {
    let seen: HashSet<&str> = vector.iter().map(|h| h.chunk.id.as_str()).collect();
    let min_vec = vector
        .iter()
        .map(|h| h.score)
        .reduce(f64::min)
        .unwrap_or(1.0);
    let ceiling = min_vec * KEYWORD_SHARE;

    let mut out = Vec::with_capacity(vector.len() + keyword.len());
    out.extend(vector.iter().cloned());

    let mut rank = 0usize;
    for hit in keyword {
        if !seen.contains(hit.chunk.id.as_str()) {
            out.push(hit.with_score(ceiling / (rank + 1) as f64));
            rank += 1;
        }
    }
    out
}

/// Combines multiple ranked lists (original question + variants) via Reciprocal Rank Fusion.
/// Ties preserve the order chunks were first encountered.
pub fn rank_fusion(lists: &[Vec<Hit>]) -> Vec<Hit> {
    let mut scores: HashMap<String, f64> = HashMap::new();
    let mut first: HashMap<String, Hit> = HashMap::new();
    let mut order: Vec<String> = Vec::new();

    for hits in lists {
        for (idx, hit) in hits.iter().enumerate() {
            let place = (idx + 1) as f64;
            let entry = scores.entry(hit.chunk.id.clone()).or_insert_with(|| {
                order.push(hit.chunk.id.clone());
                0.0
            });
            *entry += 1.0 / (RRF_K + place);
            first
                .entry(hit.chunk.id.clone())
                .or_insert_with(|| hit.clone());
        }
    }

    let mut ranked: Vec<(usize, String, f64)> = order
        .into_iter()
        .enumerate()
        .map(|(seen_idx, id)| {
            let score = scores.get(&id).copied().unwrap_or(0.0);
            (seen_idx, id, score)
        })
        .collect();

    ranked.sort_by(|a, b| b.2.total_cmp(&a.2).then_with(|| a.0.cmp(&b.0)));

    ranked
        .into_iter()
        .filter_map(|(_, id, score)| first.remove(&id).map(|h| h.with_score(score)))
        .collect()
}
