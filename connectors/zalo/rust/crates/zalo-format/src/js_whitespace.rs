//! ECMAScript WhiteSpace + LineTerminator (ES2023 12.2, 12.3) helpers.
//!
//! Matches JS `String.prototype.trim` and `\s` / `\S` exactly (including U+FEFF,
//! and excluding U+001C..=U+001F and U+0085).

/// Exact ECMAScript WhiteSpace + LineTerminator character set.
pub const JS_WS_CHARS: &str = "\u{0009}\u{000A}\u{000B}\u{000C}\u{000D}\u{0020}\u{00A0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}";

/// Regex character class for ECMAScript `\s`.
pub const JS_S: &str = "[\u{0009}\u{000A}\u{000B}\u{000C}\u{000D}\u{0020}\u{00A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}]";

/// Regex character class for ECMAScript `\S`.
pub const JS_NOT_S: &str = "[^\u{0009}\u{000A}\u{000B}\u{000C}\u{000D}\u{0020}\u{00A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}]";

/// Returns `true` if `ch` is in ECMAScript WhiteSpace or LineTerminator.
#[inline]
pub const fn is_js_whitespace(ch: char) -> bool {
    matches!(
        ch,
        '\u{0009}'
            | '\u{000A}'
            | '\u{000B}'
            | '\u{000C}'
            | '\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    )
}

/// Returns `true` if `ch` is an ECMAScript LineTerminator (`\n`, `\r`, U+2028, U+2029).
#[inline]
pub const fn is_js_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// ECMAScript `String.prototype.trim()`.
#[inline]
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

/// ECMAScript `String.prototype.trimStart()`.
#[inline]
pub fn js_trim_start(text: &str) -> &str {
    text.trim_start_matches(is_js_whitespace)
}

/// ECMAScript `String.prototype.trimEnd()`.
#[inline]
pub fn js_trim_end(text: &str) -> &str {
    text.trim_end_matches(is_js_whitespace)
}
