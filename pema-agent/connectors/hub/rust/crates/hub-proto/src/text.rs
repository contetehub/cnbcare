use std::sync::LazyLock;

use regex::{Captures, Regex};

use crate::leak::is_invisible;
use crate::{leaks_prompt, HubError, HubResult};

/// Kẹp số thứ tự của đoạn đang cất; ký tự này bị loại khỏi văn bản vào trước khi dùng.
const MARK: char = '\0';
const SILENT_TOKEN: &str = "[SILENT]";

macro_rules! regex {
    ($name:ident, $pattern:expr) => {
        static $name: LazyLock<Regex> =
            LazyLock::new(|| Regex::new($pattern).expect("static regex is valid"));
    };
}

regex!(FENCE_BLOCK, r"(?s)```[A-Za-z0-9+#._-]{0,32}[ \t]*\n(.*?)```");
regex!(FENCE_INLINE, r"```([^`\n\x00]+)```");
regex!(FENCE_LEFTOVER, r"(?m)^[ \t]*```[A-Za-z0-9+#._-]{0,32}[ \t]*$\n?");
regex!(INLINE_CODE, r"`([^`\n\x00]+)`");
regex!(LINK, r"!?\[([^\]\n]{0,200})\]\(([^)\n]{0,2000})\)");
regex!(LINK_TARGET, r"(?i)^(?:https?://|ftp://|www\.|mailto:|tel:|/)");
regex!(BARE_URL, r"(?i)\b(?:https?://|www\.)[^\s<>*`\x00]+");
regex!(LINE_BREAK_TAG, r"(?i)<br[ \t]*/?>");
regex!(COLOR_TAG, r"(?i)</?(?:do|cam|vang|xanh|gach)>");
regex!(HEADING, r"(?m)^[ \t]{0,3}#{1,6}[ \t]+");
regex!(RULE_LINE, r"(?m)^[ \t]*(?:-{3,}|\*{3,}|_{3,})[ \t]*$\n?");
regex!(TABLE_RULE, r"(?m)^[ \t]*\|?[ \t]*:?-+:?[ \t]*(?:\|[ \t]*:?-+:?[ \t]*)*\|?[ \t]*$\n?");
regex!(BLANK_LINES, r"\n[ \t]*\n(?:[ \t]*\n)+");
regex!(STASHED, r"\x00([0-9]+)\x00");

/// Cất đoạn phải giữ nguyên văn (mã, địa chỉ web) để các bước làm sạch không chạm vào.
#[derive(Default)]
struct Stash(Vec<String>);

impl Stash {
    fn put(&mut self, kept: &str) -> String {
        self.0.push(kept.to_string());
        format!("{MARK}{}{MARK}", self.0.len() - 1)
    }

    fn restore(&self, text: &str) -> String {
        STASHED
            .replace_all(text, |caps: &Captures<'_>| {
                caps[1]
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| self.0.get(i))
                    .cloned()
                    .unwrap_or_default()
            })
            .into_owned()
    }
}

/// Bỏ cặp `marker` quanh một đoạn trong cùng dòng. Dấu dính vào chữ hoặc số (`2*3*4`, `09***88`) giữ nguyên.
fn strip_pair(text: &str, marker: &str) -> String {
    let Some(mark) = marker.chars().next().filter(|_| text.contains(marker)) else {
        return text.to_string();
    };
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == mark;
    let closes_before = |next: Option<char>| marker == "**" || !next.is_some_and(is_word);

    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut prev: Option<char> = None;
    while let Some(ch) = rest.chars().next() {
        if ch == mark && !prev.is_some_and(is_word) {
            let pair = rest.strip_prefix(marker).and_then(|body| {
                let end = body.find([mark, '\n'])?;
                let after = body[end..].strip_prefix(marker)?;
                let inner = &body[..end];
                let tight = !inner.is_empty()
                    && !inner.starts_with(char::is_whitespace)
                    && !inner.ends_with(char::is_whitespace);
                (tight && closes_before(after.chars().next())).then_some((inner, after))
            });
            if let Some((inner, after)) = pair {
                out.push_str(inner);
                rest = after;
                prev = Some(mark);
                continue;
            }
        }
        out.push(ch);
        prev = Some(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out
}

fn is_silent_line(line: &str) -> bool {
    let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    compact.eq_ignore_ascii_case(SILENT_TOKEN)
}

fn plain_link(caps: &Captures<'_>) -> String {
    let label = caps[1].trim();
    let target = caps[2].trim();
    // Địa chỉ có thể kèm tiêu đề: `[chữ](https://... "tiêu đề")`.
    let url = target.split_whitespace().next().unwrap_or_default();
    if !LINK_TARGET.is_match(url) {
        return caps[0].to_string();
    }
    if label.is_empty() || label == url {
        url.to_string()
    } else {
        format!("{label} ({url})")
    }
}

/// Đổi câu trả lời Markdown thành văn bản thuần cho nền tảng không hiển thị định dạng.
pub fn clean_markdown(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let text: String = text
        .chars()
        .filter(|&c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();

    let mut stash = Stash::default();
    let text = FENCE_BLOCK.replace_all(&text, |c: &Captures<'_>| stash.put(c[1].trim_end()));
    let text = FENCE_INLINE.replace_all(&text, |c: &Captures<'_>| stash.put(c[1].trim()));
    let text = FENCE_LEFTOVER.replace_all(&text, "");
    let text = INLINE_CODE.replace_all(&text, |c: &Captures<'_>| stash.put(&c[1]));
    let text = LINK.replace_all(&text, plain_link);
    let text = BARE_URL.replace_all(&text, |c: &Captures<'_>| {
        let whole = &c[0];
        let url = whole
            .strip_suffix("__")
            .or_else(|| whole.strip_suffix("~~"))
            .unwrap_or(whole);
        format!("{}{}", stash.put(url), &whole[url.len()..])
    });

    let text = LINE_BREAK_TAG.replace_all(&text, "\n");
    let text = COLOR_TAG.replace_all(&text, "");
    let text = TABLE_RULE.replace_all(&text, |c: &Captures<'_>| {
        if c[0].contains('|') && c[0].contains("--") {
            String::new()
        } else {
            c[0].to_string()
        }
    });
    let text = RULE_LINE.replace_all(&text, "");
    let mut text = HEADING.replace_all(&text, "").into_owned();
    for marker in ["***", "*", "**", "*", "__", "~~"] {
        text = strip_pair(&text, marker);
    }

    let text = text
        .split('\n')
        .filter(|line| !is_silent_line(line))
        .collect::<Vec<_>>()
        .join("\n");
    let text = BLANK_LINES.replace_all(&text, "\n\n");
    stash.restore(&text).trim().to_string()
}

/// Chốt chặn cuối trước khi một câu trả lời của Agent vào hàng gửi.
pub fn prepare_outbound(text: &str) -> HubResult<String> {
    if leaks_prompt(text) {
        return Err(HubError::refused(
            "Câu trả lời có dấu hiệu lộ hướng dẫn nội bộ nên không được gửi.",
        ));
    }
    let cleaned = clean_markdown(text);
    if cleaned.chars().all(|c| c.is_whitespace() || is_invisible(c)) {
        return Err(HubError::refused("Câu trả lời không có nội dung để gửi."));
    }
    Ok(cleaned)
}

/// Dấu thanh tổ hợp, bộ chọn biến thể, màu da và ký tự nối: phải đi liền ký tự đứng trước.
fn joins_previous(c: char) -> bool {
    matches!(
        c,
        '\u{0300}'..='\u{036F}'
            | '\u{200D}'
            | '\u{20E3}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{1F3FB}'..='\u{1F3FF}'
    )
}

fn hard_cut(text: &str, limit: usize) -> usize {
    let mut cut = limit;
    while cut > 0 {
        let after = text[cut..].chars().next();
        let before = text[..cut].chars().next_back();
        if !after.is_some_and(joins_previous) && before != Some('\u{200D}') {
            return cut;
        }
        cut -= before.map_or(cut, char::len_utf8);
    }
    limit
}

fn sentence_end(window: &str) -> Option<usize> {
    let mut found = None;
    let mut prev: Option<char> = None;
    for (at, c) in window.char_indices() {
        if c.is_whitespace() && prev.is_some_and(|p| matches!(p, '.' | '!' | '?' | '…')) {
            found = Some(at);
        }
        prev = Some(c);
    }
    found
}

/// Tách theo số ký tự Unicode, ưu tiên đoạn, dòng, câu rồi khoảng trắng nằm ở nửa sau của phần.
/// `max_chars == 0` nghĩa là không giới hạn.
pub fn split_reply(text: &str, max_chars: usize) -> Vec<String> {
    let mut rest = text.trim();
    let mut parts = Vec::new();
    while !rest.is_empty() {
        let limit_at = match rest.char_indices().nth(max_chars) {
            Some((at, _)) if max_chars > 0 => at,
            _ => {
                parts.push(rest.to_string());
                break;
            }
        };
        let window_end = rest[limit_at..]
            .chars()
            .next()
            .map_or(limit_at, |c| limit_at + c.len_utf8());
        let window = &rest[..window_end];
        let half = rest
            .char_indices()
            .nth(max_chars / 2)
            .map_or(0, |(at, _)| at);

        let cut = [
            window.rfind("\n\n"),
            window.rfind('\n'),
            sentence_end(window),
            window.rfind(char::is_whitespace),
        ]
        .into_iter()
        .flatten()
        .find(|&at| at > 0 && at >= half)
        .unwrap_or_else(|| hard_cut(rest, limit_at));

        parts.push(rest[..cut].trim_end().to_string());
        rest = rest[cut..].trim_start();
    }
    parts
}
