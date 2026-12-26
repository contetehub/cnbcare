//! UTF-16 and JavaScript string-length semantics for Zalo rich-text offsets.
//!
//! `zca-js` passes `Style.start` / `Style.len` straight into `textProperties`,
//! counting UTF-16 code units (same as JS `String.length`, where astral emoji = 2 units).

pub use crate::js_whitespace::{
    is_js_line_terminator, is_js_whitespace, js_trim, js_trim_end, js_trim_start, JS_NOT_S, JS_S,
    JS_WS_CHARS,
};

/// JS `String.length` of a UTF-8 string (number of UTF-16 code units).
#[inline]
pub fn utf16_len(text: &str) -> usize {
    if text.is_ascii() {
        text.len()
    } else {
        text.encode_utf16().count()
    }
}

/// Encodes `text` into UTF-16 code units.
#[inline]
pub fn to_units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// Decodes UTF-16 code units back into a UTF-8 `String` (unpaired surrogates become U+FFFD).
#[inline]
pub fn from_units(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

/// JS `text.slice(start, start + length)` with offsets in UTF-16 code units.
pub fn utf16_slice(text: &str, start: usize, length: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if start >= units.len() || length == 0 {
        return String::new();
    }
    let end = start.saturating_add(length).min(units.len());
    String::from_utf16_lossy(&units[start..end])
}

/// Converts a UTF-16 code-unit offset to the corresponding UTF-8 byte index in `text`.
/// If `offset` falls inside a surrogate pair or beyond the end, snaps to the nearest boundary.
pub fn utf16_to_byte_index(text: &str, offset: usize) -> usize {
    let mut u16_pos = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if u16_pos >= offset {
            return byte_idx;
        }
        u16_pos += ch.len_utf16();
    }
    text.len()
}

/// Converts a UTF-8 byte index in `text` to a UTF-16 code-unit offset.
pub fn byte_index_to_utf16(text: &str, byte_index: usize) -> usize {
    let clamped = byte_index.min(text.len());
    utf16_len(&text[..clamped])
}

#[inline]
const fn is_high_surrogate(unit: u16) -> bool {
    unit >= 0xD800 && unit <= 0xDBFF
}

#[inline]
const fn is_low_surrogate(unit: u16) -> bool {
    unit >= 0xDC00 && unit <= 0xDFFF
}

/// Moves `cut` (a UTF-16 code-unit index) off the middle of a surrogate pair.
///
/// Backs up by one unit; when that would leave an empty head (`cut == 1`),
/// moves forward instead so the caller still makes progress.
pub fn khong_cat_giua_cap_thay_the(units: &[u16], cut: usize) -> usize {
    if cut > 0
        && cut < units.len()
        && is_high_surrogate(units[cut - 1])
        && is_low_surrogate(units[cut])
    {
        if cut > 1 {
            cut - 1
        } else {
            cut + 1
        }
    } else {
        cut
    }
}
