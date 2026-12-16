//! Markdown frontmatter (`--- ... ---`), heading outline, chunk/table splitting,
//! content hashing, and PII/structural warnings for the knowledge admin/ingest pipeline.
//!
//! Pure functions, no database. Reuses `plugin_knowledge` text folding/tokenization primitives.

use std::sync::OnceLock;

use chrono::NaiveDate;
use regex::Regex;
use serde::Serialize;
use sha2::{Digest, Sha256};

/// A section shorter than this (a heading with a line under it) joins the chunk before it.
pub const MIN_CHUNK_CHARS: usize = 60;
pub const MAX_CHUNK_CHARS: usize = 1500;
pub const LIFECYCLES: &[&str] = &["active", "draft", "superseded", "adversarial"];

/// SHA-256 hex digest of trimmed text (`content_hash` on `kb_source`).
pub fn content_hash(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.trim().as_bytes());
    hex::encode(hasher.finalize())
}

// ============================================================================
// YAML Frontmatter Head
// ============================================================================

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Head {
    pub doc_code: Option<String>,
    pub title: Option<String>,
    pub tenant_id: Option<String>,
    pub version: Option<String>,
    pub lifecycle: Option<String>,
    pub effective_from: Option<NaiveDate>,
    pub effective_to: Option<NaiveDate>,
    pub audience: Option<String>,
    pub ingest_role: Option<String>,
}

fn head_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)^---\n(.*?)\n---\n?").expect("valid frontmatter regex"))
}

fn trailing_comment_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+#.*$").expect("valid trailing comment regex"))
}

fn heading_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(#{1,6})\s+(.+?)\s*#*\s*$").expect("valid heading regex"))
}

fn paragraph_split_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\n\s*\n").expect("valid paragraph split regex"))
}

fn table_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?m)^[ \t]*\|[^\n]*\|[ \t]*\n[ \t]*\|[ \t:|-]+\|[ \t]*$")
            .expect("valid markdown table regex")
    })
}

fn phone_anchored_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(?:\+?84|0)(?:[\s.-]?\d){8,10}(?:$|[^\d])").expect("valid phone regex")
    })
}

fn digit_run_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\d+").expect("valid digit run regex"))
}

fn email_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[\w.+-]+@[\w-]+\.[\w.-]+").expect("valid email regex"))
}

/// Splits the optional YAML head (`---` block of `key: value` lines at the very top)
/// from the body after it, normalizing `\r\n` to `\n` and stripping a leading UTF-8 BOM.
pub fn split_head(text: &str) -> (Head, String) {
    let (_, head, body) = split_head_with_prefix(text);
    (head, body)
}

/// Same as [`split_head`], also returning the exact raw frontmatter prefix (normalized)
/// so operations like section splitting preserve the original YAML head verbatim.
pub fn split_head_with_prefix(text: &str) -> (String, Head, String) {
    let normalized = text.replace("\r\n", "\n");
    let stripped = normalized.trim_start_matches('\u{feff}');
    let Some(caps) = head_regex().captures(stripped) else {
        return (String::new(), Head::default(), stripped.to_string());
    };
    let full = caps.get(0).expect("group 0 always exists");
    let block = caps.get(1).map(|m| m.as_str()).unwrap_or("");
    let head = parse_head(block);
    let prefix = stripped[..full.end()].to_string();
    let body = stripped[full.end()..].to_string();
    (prefix, head, body)
}

fn parse_head(block: &str) -> Head {
    let mut values = std::collections::HashMap::<String, String>::new();
    for line in block.lines() {
        let Some((key, val)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        values.insert(key.to_string(), unquote(val.trim()));
    }

    let get = |k: &str| values.get(k).map(String::as_str);
    let status = get("status").unwrap_or("");
    let audience = get("audience").unwrap_or("");
    let role = get("ingest_role").unwrap_or("");

    Head {
        doc_code: parse_text(get("doc_id")),
        title: parse_text(get("title")),
        tenant_id: parse_text(get("tenant_id")),
        version: parse_text(get("version")),
        lifecycle: if LIFECYCLES.contains(&status) {
            Some(status.to_string())
        } else {
            None
        },
        effective_from: parse_date(get("effective_from")),
        effective_to: parse_date(get("effective_to")),
        audience: match audience {
            "patient" | "staff" => Some(audience.to_string()),
            _ => None,
        },
        ingest_role: match role {
            "challenge" | "kb" => Some(role.to_string()),
            _ => None,
        },
    }
}

fn unquote(value: &str) -> String {
    let bytes = value.as_bytes();
    if bytes.len() >= 2 && bytes[0] == bytes[bytes.len() - 1] && (bytes[0] == b'"' || bytes[0] == b'\'')
    {
        return value[1..value.len() - 1].to_string();
    }
    trailing_comment_regex()
        .replace(value, "")
        .trim()
        .to_string()
}

fn parse_text(value: Option<&str>) -> Option<String> {
    let raw = value?;
    match raw.to_lowercase().as_str() {
        "" | "null" | "none" | "~" => None,
        _ => Some(raw.to_string()),
    }
}

fn parse_date(value: Option<&str>) -> Option<NaiveDate> {
    let text = parse_text(value)?;
    let prefix: String = text.chars().take(10).collect();
    NaiveDate::parse_from_str(&prefix, "%Y-%m-%d").ok()
}

// ============================================================================
// Headings, Outline, Sections, and Chunks
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OutlineNode {
    pub level: usize,
    pub title: String,
    pub chunks: usize,
    pub chars: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub path: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub level: usize,
    pub title: String,
    pub path: Vec<String>,
    pub lines: Vec<String>,
}

impl Section {
    pub fn text(&self) -> String {
        self.lines.join("\n").trim().to_string()
    }
}

/// Cuts `body` at every Markdown heading (`#`..`######`). Text before the first heading
/// is returned as an initial section with `level == 0`.
pub fn sections(body: &str) -> Vec<Section> {
    let mut found = vec![Section {
        level: 0,
        title: String::new(),
        path: Vec::new(),
        lines: Vec::new(),
    }];
    let mut stack: Vec<(usize, String)> = Vec::new();
    let re = heading_regex();

    for line in body.split('\n') {
        if let Some(caps) = re.captures(line) {
            let level = caps.get(1).map(|m| m.as_str().len()).unwrap_or(1);
            let title = caps
                .get(2)
                .map(|m| m.as_str().trim().to_string())
                .unwrap_or_default();
            stack.retain(|(lvl, _)| *lvl < level);
            stack.push((level, title.clone()));
            let path = stack.iter().map(|(_, t)| t.clone()).collect();
            found.push(Section {
                level,
                title,
                path,
                lines: Vec::new(),
            });
        } else if let Some(last) = found.last_mut() {
            last.lines.push(line.to_string());
        }
    }
    found
}

/// Builds the heading outline with per-section chunk count and character count.
pub fn outline(body: &str) -> Vec<OutlineNode> {
    let cut = sections(body);
    let counts = chunk_counts(&cut);
    cut.iter()
        .enumerate()
        .filter(|(_, sec)| sec.level > 0)
        .map(|(idx, sec)| OutlineNode {
            level: sec.level,
            title: sec.title.clone(),
            chunks: counts.get(&idx).copied().unwrap_or(0),
            chars: sec.text().chars().count(),
        })
        .collect()
}

/// Cuts a document body into ordered chunks following its heading hierarchy.
pub fn chunk(body: &str, title: &str) -> Vec<Piece> {
    pieces(&sections(body), title)
        .into_iter()
        .map(|(_, piece)| piece)
        .collect()
}

fn chunk_counts(cut: &[Section]) -> std::collections::HashMap<usize, usize> {
    let mut counts = std::collections::HashMap::new();
    for (idx, _) in pieces(cut, "") {
        *counts.entry(idx).or_insert(0) += 1;
    }
    counts
}

fn pieces(cut: &[Section], title: &str) -> Vec<(usize, Piece)> {
    let mut merged: Vec<(usize, String, String)> = Vec::new();
    for (index, section) in cut.iter().enumerate() {
        let text = section.text();
        if text.is_empty() {
            continue;
        }
        let path = if section.path.is_empty() {
            title.to_string()
        } else {
            section.path.join(" > ")
        };
        if let Some(last) = merged.last_mut() {
            if text.chars().count() < MIN_CHUNK_CHARS {
                let heading = section.path.last().map(String::as_str).unwrap_or("");
                let combined = format!("{}\n\n{}\n{}", last.2, heading, text);
                last.2 = combined.trim().to_string();
                continue;
            }
        }
        merged.push((index, path, text));
    }

    let mut out = Vec::new();
    for (index, path, text) in merged {
        for part in split_long(&text) {
            out.push((
                index,
                Piece {
                    path: path.clone(),
                    text: part,
                },
            ));
        }
    }
    out
}

fn split_long(text: &str) -> Vec<String> {
    if text.chars().count() <= MAX_CHUNK_CHARS {
        return vec![text.to_string()];
    }
    let mut parts: Vec<String> = vec![String::new()];
    for paragraph in paragraph_split_regex().split(text) {
        let cur_len = parts.last().map(|p| p.chars().count()).unwrap_or(0);
        let para_len = paragraph.chars().count();
        if cur_len > 0 && cur_len + para_len + 2 > MAX_CHUNK_CHARS {
            parts.push(String::new());
        }
        if let Some(last) = parts.last_mut() {
            let joined = if last.is_empty() {
                paragraph.trim().to_string()
            } else {
                format!("{last}\n\n{paragraph}").trim().to_string()
            };
            *last = joined;
        }
    }

    let mut out = Vec::new();
    for part in parts {
        if part.is_empty() {
            continue;
        }
        if part.chars().count() <= MAX_CHUNK_CHARS {
            out.push(part);
            continue;
        }
        let chars: Vec<char> = part.chars().collect();
        for window in chars.chunks(MAX_CHUNK_CHARS) {
            out.push(window.iter().collect());
        }
    }
    out
}

/// Counts Markdown tables (a header row followed by a `|---|` separator line).
pub fn count_tables(body: &str) -> usize {
    table_regex().find_iter(body).count()
}

// ============================================================================
// Content & PII Warnings
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContentWarning {
    pub code: String,
    pub level: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

fn contains_phone(body: &str) -> bool {
    let re = phone_anchored_regex();
    let mut prev_is_digit = false;
    for (idx, ch) in body.char_indices() {
        if !prev_is_digit && matches!(ch, '+' | '8' | '0') && re.is_match(&body[idx..]) {
            return true;
        }
        prev_is_digit = ch.is_numeric();
    }
    false
}

fn contains_citizen_id(body: &str) -> bool {
    digit_run_regex()
        .find_iter(body)
        .any(|m| m.as_str().chars().count() == 12)
}

fn contains_email(body: &str) -> bool {
    email_regex().is_match(body)
}

/// Structural and personal-data (PII) warnings for preview before ingest.
pub fn content_warnings(body: &str, nodes: &[OutlineNode]) -> Vec<ContentWarning> {
    let mut found = Vec::new();
    if !body.trim().is_empty() && nodes.is_empty() {
        found.push(ContentWarning {
            code: "no_headings".to_string(),
            level: "warn".to_string(),
            text: "Không thấy tiêu đề nào: cả tài liệu sẽ được chia theo đoạn văn, tìm sẽ kém chính xác hơn.".to_string(),
            fix: Some("Thêm tiêu đề ## cho từng mục rồi nạp lại.".to_string()),
        });
    }

    let mut personal = Vec::new();
    if contains_phone(body) {
        personal.push("số điện thoại");
    }
    if contains_citizen_id(body) {
        personal.push("số CCCD");
    }
    if contains_email(body) {
        personal.push("email");
    }
    if !personal.is_empty() {
        found.push(ContentWarning {
            code: "personal_data".to_string(),
            level: "info".to_string(),
            text: format!(
                "Có {} trong văn bản. Kiểm tra kỹ trước khi lưu thông tin định danh cá nhân vào kho tri thức.",
                personal.join(", ")
            ),
            fix: Some(
                "Nếu là thông tin liên hệ công việc cần tra cứu thì giữ; nếu là dữ liệu cá nhân nhạy cảm không cần thiết thì xóa khỏi tệp."
                    .to_string(),
            ),
        });
    }

    found
}
