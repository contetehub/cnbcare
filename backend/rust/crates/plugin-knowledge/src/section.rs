//! Small-to-big parent section expansion: replaces a matched child chunk with the
//! surrounding sibling chunks under its parent heading path, up to a character budget.

use std::collections::HashSet;

use crate::models::{Chunk, Hit};

pub const SEPARATOR: &str = " > ";
pub const MIN_DEPTH: usize = 2;
pub const MAX_SECTION_CHARS: usize = 1200;

/// Returns the headings above the last one, or empty if the path has fewer than `MIN_DEPTH` segments.
pub fn parent_of(path: &str) -> String {
    let parts: Vec<&str> = path.split(SEPARATOR).collect();
    if parts.len() >= MIN_DEPTH {
        parts[..parts.len() - 1].join(SEPARATOR)
    } else {
        String::new()
    }
}

/// Returns true if `path` equals `parent` or lies strictly under `parent + SEPARATOR`.
pub fn in_section(path: &str, parent: &str) -> bool {
    if path == parent {
        return true;
    }
    path.strip_prefix(parent)
        .is_some_and(|rest| rest.starts_with(SEPARATOR))
}

/// Widens a hit with sibling chunks from the same parent section up to `limit` characters.
/// Returns the widened hit and the set of chunk IDs absorbed into it.
pub fn widen(hit: &Hit, members: &[Chunk], limit: usize) -> (Hit, HashSet<String>) {
    let parent = parent_of(&hit.chunk.path);
    let mut ordered: Vec<&Chunk> = members.iter().collect();
    ordered.sort_by_key(|c| c.ordinal);

    let alone = || {
        let mut set = HashSet::with_capacity(1);
        set.insert(hit.chunk.id.clone());
        (hit.clone(), set)
    };

    if parent.is_empty() || ordered.len() < 2 {
        return alone();
    }
    let Some(at) = ordered.iter().position(|c| c.id == hit.chunk.id) else {
        return alone();
    };

    let chosen = nearest(&ordered, at, limit);
    if chosen.len() < 2 {
        return alone();
    }

    let body = chosen
        .iter()
        .map(|c| render_part(c, &parent))
        .collect::<Vec<_>>()
        .join("\n\n");

    let mut chunk = hit.chunk.clone();
    chunk.path = parent;
    chunk.body = body;
    let taken: HashSet<String> = chosen.into_iter().map(|c| c.id.clone()).collect();
    (hit.with_chunk(chunk), taken)
}

fn nearest<'a>(ordered: &[&'a Chunk], at: usize, limit: usize) -> Vec<&'a Chunk> {
    let total_chars: usize = ordered.iter().map(|c| c.body.chars().count()).sum();
    if total_chars <= limit {
        return ordered.to_vec();
    }

    let mut low = at;
    let mut high = at;
    let mut used = ordered[at].body.chars().count();
    let mut prefer_before = true;

    loop {
        let before = if low > 0 { Some(ordered[low - 1]) } else { None };
        let after = if high + 1 < ordered.len() {
            Some(ordered[high + 1])
        } else {
            None
        };

        let candidates = if prefer_before {
            [(true, before), (false, after)]
        } else {
            [(false, after), (true, before)]
        };

        let mut picked: Option<(bool, &Chunk)> = None;
        for (is_before, cand) in candidates {
            if let Some(chunk) = cand {
                if used + chunk.body.chars().count() <= limit {
                    picked = Some((is_before, chunk));
                    break;
                }
            }
        }

        let Some((is_before, taken)) = picked else {
            return ordered[low..=high].to_vec();
        };
        used += taken.body.chars().count();
        if is_before {
            low -= 1;
            prefer_before = false;
        } else {
            high += 1;
            prefer_before = true;
        }
    }
}

fn render_part(chunk: &Chunk, parent: &str) -> String {
    if chunk.path == parent {
        return chunk.body.clone();
    }
    let prefix_len = parent.len() + SEPARATOR.len();
    let heading = chunk.path.get(prefix_len..).unwrap_or("");
    if heading.is_empty() {
        chunk.body.clone()
    } else {
        format!("{heading}\n{}", chunk.body)
    }
}
