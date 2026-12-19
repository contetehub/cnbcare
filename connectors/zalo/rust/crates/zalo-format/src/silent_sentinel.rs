//! Recognition of the `[SILENT]` sentinel in scheduled or regular agent replies.

use crate::js_whitespace::{is_js_whitespace, js_trim};

pub const SILENT_TOKEN: &str = "[SILENT]";

/// Returns `true` when `line` (trimmed, ignoring inner ECMAScript whitespace) equals `[SILENT]`.
fn is_exact_token(line: &str) -> bool {
    let compact: String = js_trim(line)
        .to_uppercase()
        .chars()
        .filter(|&ch| !is_js_whitespace(ch))
        .collect();
    compact == SILENT_TOKEN
}

/// Returns `true` if this single line contains ONLY the `[SILENT]` sentinel label.
pub fn la_dong_sentinel(line: &str) -> bool {
    is_exact_token(line)
}

/// Returns `true` if the whole answer should be swallowed (not sent).
///
/// Accepts when:
/// - the whole answer (trimmed) is only `[SILENT]`;
/// - `[SILENT]` stands alone on the first or last non-blank line;
/// - the trimmed answer starts with `[SILENT]` (case-insensitive).
pub fn is_silent_response(text: &str) -> bool {
    let stripped = js_trim(text);
    if stripped.is_empty() {
        return false;
    }

    if is_exact_token(stripped) {
        return true;
    }

    let lines: Vec<&str> = stripped
        .split('\n')
        .map(|ln| ln.strip_suffix('\r').unwrap_or(ln))
        .filter(|ln| !js_trim(ln).is_empty())
        .collect();

    if let (Some(&first), Some(&last)) = (lines.first(), lines.last()) {
        if is_exact_token(first) || is_exact_token(last) {
            return true;
        }
    }

    let prefix: String = stripped.chars().take(SILENT_TOKEN.len()).collect();
    prefix.to_uppercase().starts_with(SILENT_TOKEN)
}
