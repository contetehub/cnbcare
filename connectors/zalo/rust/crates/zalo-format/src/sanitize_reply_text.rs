//! Final output sanitization guardrail before sending agent replies to Zalo.
//!
//! All regexes and scanners are strictly linear-time O(n) and reproduce the exact
//! ECMAScript / Python reference semantics without lookaround regex syntax.

use std::sync::OnceLock;

use regex::{Captures, Regex};

use crate::prompt_leak_markers::DAU_HIEU_RO_PROMPT;
use crate::sanitize_code_block::{tach_khoi_code, tra_khoi_code_ve, MOC_KHOI};
use crate::silent_sentinel::la_dong_sentinel;
use crate::utf16_text::{is_js_line_terminator, is_js_whitespace, js_trim};

/// Result of reply sanitization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KetQuaLamSach {
    /// Sanitized text. Empty when `chan` is `true` — do not send.
    pub text: String,
    /// Blocked outright (e.g., system prompt leak).
    pub chan: bool,
    /// List of modifications performed (for logging). Empty when untouched.
    pub da_sua: Vec<String>,
}

#[inline]
const fn is_word_or_star(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == '*'
}

fn inline_code_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"`([^`\n]+)`").expect("valid inline code regex"))
}

fn bo_inline_code(text: &str, da_sua: &mut Vec<String>) -> String {
    let sau = inline_code_re()
        .replace_all(text, |caps: &Captures<'_>| caps[1].to_string())
        .into_owned();
    if sau != text {
        da_sua.push("inline code".to_string());
    }
    sau
}

/// `# Tiêu đề` -> `Tiêu đề` at ECMAScript line starts (`JS_LINE_START[ \t]{0,3}#{1,6}[ \t]+`).
fn bo_tieu_de(text: &str, da_sua: &mut Vec<String>) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    let mut at_line_start = true;
    let mut changed = false;

    while i < bytes.len() {
        if at_line_start {
            let mut j = i;
            let mut lead_ws = 0usize;
            while j < bytes.len() && lead_ws < 3 && (bytes[j] == b' ' || bytes[j] == b'\t') {
                j += 1;
                lead_ws += 1;
            }
            let mut hashes = 0usize;
            while j < bytes.len() && hashes < 6 && bytes[j] == b'#' {
                j += 1;
                hashes += 1;
            }
            if hashes >= 1 {
                let ws_start = j;
                while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                    j += 1;
                }
                if j > ws_start {
                    changed = true;
                    i = j;
                    at_line_start = false;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        at_line_start = is_js_line_terminator(ch);
        i += ch.len_utf8();
    }

    if changed {
        da_sua.push("tiêu đề".to_string());
    }
    out
}

fn starts_with_ascii_ignore_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len()
        && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

fn la_dia_chi(noi: &str) -> bool {
    starts_with_ascii_ignore_case(noi, "http://")
        || starts_with_ascii_ignore_case(noi, "https://")
        || starts_with_ascii_ignore_case(noi, "www.")
        || starts_with_ascii_ignore_case(noi, "mailto:")
        || starts_with_ascii_ignore_case(noi, "tel:")
        || starts_with_ascii_ignore_case(noi, "ftp://")
        || noi.starts_with('/')
}

fn lien_ket_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"!?\[([^\]\n]{0,200})\]\(([^)\n]{0,500})\)").expect("valid markdown link regex")
    })
}

fn bo_lien_ket(text: &str, da_sua: &mut Vec<String>) -> String {
    let sau = lien_ket_re()
        .replace_all(text, |caps: &Captures<'_>| {
            let nguyen_van = &caps[0];
            let chu = &caps[1];
            let trong = &caps[2];
            let noi = js_trim(trong);
            if !la_dia_chi(noi) {
                return nguyen_van.to_string();
            }
            if !js_trim(chu).is_empty() {
                format!("{chu} ({noi})")
            } else {
                noi.to_string()
            }
        })
        .into_owned();
    if sau != text {
        da_sua.push("liên kết".to_string());
    }
    sau
}

/// `**đậm**` -> `đậm`.
///
/// Exact equivalent of `(?<![A-Za-z0-9_*])\*\*(?!{JS_S})([^*\n]+?)(?<!{JS_S})\*\*`.
fn bo_dam(text: &str, da_sua: &mut Vec<String>) -> String {
    if !text.contains("**") {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    let mut changed = false;

    while i < bytes.len() {
        if bytes[i] == b'*'
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'*'
            && text[..i].chars().next_back().map_or(true, |c| !is_word_or_star(c))
        {
            let c_start = i + 2;
            let mut j = c_start;
            while j < bytes.len() && bytes[j] != b'*' && bytes[j] != b'\n' {
                let ch = text[j..].chars().next().unwrap();
                j += ch.len_utf8();
            }
            if j > c_start && j + 1 < bytes.len() && bytes[j] == b'*' && bytes[j + 1] == b'*' {
                let content = &text[c_start..j];
                let first_ch = content.chars().next().unwrap();
                let last_ch = content.chars().next_back().unwrap();
                if !is_js_whitespace(first_ch) && !is_js_whitespace(last_ch) {
                    out.push_str(content);
                    changed = true;
                    i = j + 2;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    if changed {
        da_sua.push("in đậm".to_string());
    }
    out
}

/// `*nghiêng*` -> `nghiêng`.
///
/// Exact equivalent of `(?<![A-Za-z0-9_*])\*(?!{JS_S})([^*\n]+?)(?<!{JS_S})\*(?![A-Za-z0-9_*])`.
fn bo_nghieng(text: &str, da_sua: &mut Vec<String>) -> String {
    if !text.contains('*') {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    let mut changed = false;

    while i < bytes.len() {
        if bytes[i] == b'*'
            && text[..i].chars().next_back().map_or(true, |c| !is_word_or_star(c))
        {
            let c_start = i + 1;
            let mut j = c_start;
            while j < bytes.len() && bytes[j] != b'*' && bytes[j] != b'\n' {
                let ch = text[j..].chars().next().unwrap();
                j += ch.len_utf8();
            }
            if j > c_start
                && j < bytes.len()
                && bytes[j] == b'*'
                && text[j + 1..]
                    .chars()
                    .next()
                    .map_or(true, |c| !is_word_or_star(c))
            {
                let content = &text[c_start..j];
                let first_ch = content.chars().next().unwrap();
                let last_ch = content.chars().next_back().unwrap();
                if !is_js_whitespace(first_ch) && !is_js_whitespace(last_ch) {
                    out.push_str(content);
                    changed = true;
                    i = j + 1;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    if changed {
        da_sua.push("in nghiêng".to_string());
    }
    out
}

/// Removes markdown table separator lines (`|---|---:|`).
///
/// Exact equivalent of `{JS_LINE_START}[ \t]*\|[-:| \t]*{JS_LINE_END}\r?\n?` when match contains `"--"`.
fn bo_dong_phan_cach_bang(text: &str, da_sua: &mut Vec<String>) -> String {
    if !text.contains('|') {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    let mut at_line_start = true;
    let mut changed = false;

    while i < bytes.len() {
        if at_line_start {
            let mut j = i;
            while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'|' {
                j += 1;
                while j < bytes.len()
                    && matches!(bytes[j], b'-' | b':' | b'|' | b' ' | b'\t')
                {
                    j += 1;
                }
                let at_line_end = j == bytes.len()
                    || text[j..]
                        .chars()
                        .next()
                        .is_some_and(is_js_line_terminator);
                if at_line_end {
                    let mut end = j;
                    if end < bytes.len() && bytes[end] == b'\r' {
                        end += 1;
                    }
                    if end < bytes.len() && bytes[end] == b'\n' {
                        end += 1;
                    }
                    if text[i..j].contains("--") {
                        changed = true;
                    } else {
                        out.push_str(&text[i..end]);
                    }
                    at_line_start = end > j;
                    i = end;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        at_line_start = is_js_line_terminator(ch);
        i += ch.len_utf8();
    }

    if changed {
        da_sua.push("dòng kẻ bảng".to_string());
    }
    out
}

fn the_mau_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i-u:</?(?:do|cam|vang|xanh|gach)>)").expect("valid color tag regex")
    })
}

fn bo_the_mau(text: &str, da_sua: &mut Vec<String>) -> String {
    if !text.contains('<') {
        return text.to_string();
    }
    let sau = the_mau_re().replace_all(text, "").into_owned();
    if sau != text {
        da_sua.push("thẻ màu".to_string());
    }
    sau
}

fn bo_sentinel(text: &str, da_sua: &mut Vec<String>) -> String {
    if !text.contains('[') {
        return text.to_string();
    }
    let dong: Vec<&str> = text
        .split('\n')
        .map(|ln| ln.strip_suffix('\r').unwrap_or(ln))
        .collect();

    let giu: Vec<&str> = dong
        .iter()
        .copied()
        .filter(|d| !la_dong_sentinel(d))
        .collect();

    if giu.len() == dong.len() {
        return text.to_string();
    }

    da_sua.push("nhãn [SILENT]".to_string());
    let mut start = 0usize;
    let mut end = giu.len();
    while start < end && js_trim(giu[start]).is_empty() {
        start += 1;
    }
    while end > start && js_trim(giu[end - 1]).is_empty() {
        end -= 1;
    }
    giu[start..end].join("\n")
}

/// Returns `true` if `text` contains any characteristic system-prompt marker.
pub fn co_dau_hieu_ro_prompt(text: &str) -> bool {
    DAU_HIEU_RO_PROMPT.iter().any(|d| text.contains(d))
}

/// Cleans a model reply for plain-text Zalo delivery (strips markdown & color tags,
/// removes leaked `[SILENT]` lines, blocks system-prompt leaks).
pub fn lam_sach_tra_loi(text: &str) -> KetQuaLamSach {
    if co_dau_hieu_ro_prompt(text) {
        return KetQuaLamSach {
            text: String::new(),
            chan: true,
            da_sua: vec!["CHẶN: rò system prompt".to_string()],
        };
    }

    let mut da_sua: Vec<String> = Vec::new();
    let sach_nul = if text.contains(MOC_KHOI) {
        text.replace(MOC_KHOI, "")
    } else {
        text.to_string()
    };

    let khoi_da_tach = tach_khoi_code(&sach_nul, &mut da_sua);

    let ra = bo_inline_code(&khoi_da_tach.than, &mut da_sua);
    let ra = bo_lien_ket(&ra, &mut da_sua);
    let ra = bo_tieu_de(&ra, &mut da_sua);
    let ra = bo_dam(&ra, &mut da_sua);
    let ra = bo_nghieng(&ra, &mut da_sua);
    let ra = bo_dong_phan_cach_bang(&ra, &mut da_sua);
    let ra = bo_the_mau(&ra, &mut da_sua);
    let ra = bo_sentinel(&ra, &mut da_sua);

    KetQuaLamSach {
        text: tra_khoi_code_ve(&ra, &khoi_da_tach.khoi),
        chan: false,
        da_sua,
    }
}

/// Sanitization for the rich-text path: keeps markdown/color tags intact for
/// `markdown_sang_style_zalo`, while still enforcing prompt-leak blocking, NUL removal,
/// and `[SILENT]` line stripping.
pub fn lam_sach_giu_dinh_dang(text: &str) -> KetQuaLamSach {
    if co_dau_hieu_ro_prompt(text) {
        return KetQuaLamSach {
            text: String::new(),
            chan: true,
            da_sua: vec!["CHẶN: rò system prompt".to_string()],
        };
    }

    let mut da_sua: Vec<String> = Vec::new();
    let sach_nul = if text.contains(MOC_KHOI) {
        text.replace(MOC_KHOI, "")
    } else {
        text.to_string()
    };

    KetQuaLamSach {
        text: bo_sentinel(&sach_nul, &mut da_sua),
        chan: false,
        da_sua,
    }
}
