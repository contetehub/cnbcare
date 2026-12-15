//! What an item must be before it is stored. Everything that reaches the prompt is checked,
//! whoever wrote it: an administrator pastes from elsewhere too. Problems stop the save; warnings
//! are shown and the save goes on.

use std::sync::OnceLock;

use core_context::{scan_for_threats, ThreatScope};
use regex::Regex;

use crate::models::{Item, KINDS, STATUSES};
use crate::scope::clean;

/// Longest description.
pub const MAX_DESCRIPTION: usize = 300;
/// Longest skill text.
pub const MAX_BODY: usize = 20_000;
/// Rules and persona go into every question in full, so they are shorter than a skill.
pub const MAX_RULES_BODY: usize = 6_000;
/// Most scopes of an item.
pub const MAX_SCOPES: usize = 20;

/// The item cannot be stored; the message says what to change.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ItemError(pub String);

/// The cleaned scopes and the warnings of a checked item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    /// Scopes checked and without repeats.
    pub scopes: Vec<String>,
    /// What the page shows without stopping the save.
    pub warnings: Vec<String>,
}

fn name_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"^[a-z0-9][a-z0-9._-]{0,63}$").expect("valid name pattern"))
}

fn phone_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"(?:\+?84|0)[\s.-]?[3-9](?:[\s.-]?[0-9]){8}").expect("valid phone pattern")
    })
}

fn digit_run_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"[0-9]+").expect("valid digit pattern"))
}

/// Whether `name` is a valid item name.
pub fn valid_name(name: &str) -> bool {
    name_pattern().is_match(name)
}

/// Checks the item; returns the cleaned scopes and the warnings.
pub fn check(item: &Item) -> Result<Checked, ItemError> {
    let fail = |msg: String| Err(ItemError(msg));
    if !KINDS.contains(&item.kind.as_str()) {
        return fail(format!("kind must be one of {}", KINDS.join(", ")));
    }
    if !STATUSES.contains(&item.status.as_str()) {
        return fail(format!("status must be one of {}", STATUSES.join(", ")));
    }
    if !valid_name(&item.name) {
        return fail(
            "name: 1-64 of a-z, 0-9, '.', '_', '-', starting with a letter or digit".to_string(),
        );
    }
    let description = item.description.trim();
    if description.is_empty() || description.contains('\n') {
        return fail("description must be one non-empty line".to_string());
    }
    if description.chars().count() > MAX_DESCRIPTION {
        return fail(format!(
            "description is longer than {MAX_DESCRIPTION} characters"
        ));
    }
    let limit = if item.kind == "skill" {
        MAX_BODY
    } else {
        MAX_RULES_BODY
    };
    if item.body.trim().is_empty() {
        return fail("the text is empty".to_string());
    }
    let length = item.body.chars().count();
    if length > limit {
        return fail(format!(
            "the text has {length} characters; a {} may have {limit}",
            item.kind
        ));
    }
    if item.scopes.len() > MAX_SCOPES {
        return fail(format!("at most {MAX_SCOPES} scopes"));
    }
    let scopes = clean(&item.scopes).map_err(ItemError)?;
    let findings = scan_for_threats(
        &format!("{}\n{}", item.description, item.body),
        ThreatScope::Strict,
    );
    if !findings.is_empty() {
        return fail(format!(
            "the text looks like an instruction injection ({}): write what to do plainly",
            findings.join(", ")
        ));
    }
    Ok(Checked {
        scopes,
        warnings: warnings(item),
    })
}

fn is_digit_at(text: &str, index: usize, before: bool) -> bool {
    if before {
        text[..index]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_digit())
    } else {
        text[index..].chars().next().is_some_and(|c| c.is_ascii_digit())
    }
}

/// A Vietnamese phone number with no digit right before or after it.
fn has_phone(text: &str) -> bool {
    let pattern = phone_pattern();
    let mut start = 0;
    while start <= text.len() {
        let Some(found) = pattern.find_at(text, start) else {
            return false;
        };
        if !is_digit_at(text, found.start(), true) && !is_digit_at(text, found.end(), false) {
            return true;
        }
        start = found.start()
            + text[found.start()..]
                .chars()
                .next()
                .map_or(1, char::len_utf8);
    }
    false
}

/// A run of exactly twelve digits (an ID card number).
fn has_cccd(text: &str) -> bool {
    digit_run_pattern()
        .find_iter(text)
        .any(|m| m.as_str().len() == 12)
}

fn warnings(item: &Item) -> Vec<String> {
    let text = format!("{}\n{}", item.description, item.body);
    let mut found = Vec::new();
    if has_phone(&text) {
        found.push("the text holds something that looks like a phone number".to_string());
    }
    if has_cccd(&text) {
        found.push("the text holds a 12-digit number that may be an ID card number".to_string());
    }
    found
}
