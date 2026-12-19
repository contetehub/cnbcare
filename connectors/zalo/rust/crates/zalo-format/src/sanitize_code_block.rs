//! Separates and restores fenced code blocks for `sanitize_reply_text` so markdown
//! cleanup never alters code content.

use std::sync::OnceLock;

use regex::{Captures, Regex};

use crate::utf16_text::js_trim_end;

/// Placeholder sentinel character for code blocks during sanitization.
pub const MOC_KHOI: char = '\u{0000}';

/// Result of extracting code blocks from a reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KhoiDaTach {
    pub than: String,
    pub khoi: Vec<String>,
}

fn nhieu_dong_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"```[A-Za-z0-9+#._-]{0,32}[ \t]{0,32}\r?\n([\s\S]*?)```")
            .expect("valid multiline code block regex")
    })
}

fn cung_dong_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"```([^`\n]+)```").expect("valid inline code block regex"))
}

fn moc_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new("\u{0000}([0-9]+)\u{0000}").expect("valid code block marker regex"))
}

/// Extracts fenced code blocks (multiline and single-line) and replaces them with NUL markers.
pub fn tach_khoi_code(text: &str, da_sua: &mut Vec<String>) -> KhoiDaTach {
    let mut khoi: Vec<String> = Vec::new();

    let than_1 = nhieu_dong_re().replace_all(text, |caps: &Captures<'_>| {
        let idx = khoi.len();
        khoi.push(js_trim_end(&caps[1]).to_string());
        format!("{MOC_KHOI}{idx}{MOC_KHOI}")
    });

    let than_2 = cung_dong_re().replace_all(&than_1, |caps: &Captures<'_>| {
        let idx = khoi.len();
        khoi.push(caps[1].to_string());
        format!("{MOC_KHOI}{idx}{MOC_KHOI}")
    });

    if !khoi.is_empty() {
        da_sua.push("khối code".to_string());
    }

    KhoiDaTach {
        than: than_2.into_owned(),
        khoi,
    }
}

/// Restores extracted code blocks to their markers after all markdown cleanup steps finish.
pub fn tra_khoi_code_ve(text: &str, khoi: &[String]) -> String {
    if khoi.is_empty() {
        return text.to_string();
    }

    moc_re()
        .replace_all(text, |caps: &Captures<'_>| {
            let so = &caps[1];
            if so.len() <= 9 {
                if let Ok(i) = so.parse::<usize>() {
                    if let Some(block) = khoi.get(i) {
                        return block.clone();
                    }
                }
            }
            caps[0].to_string()
        })
        .into_owned()
}
