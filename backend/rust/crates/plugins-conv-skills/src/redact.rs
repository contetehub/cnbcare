//! Hiding who a conversation is about, so a customer's words can be shown to another customer's question.
//!
//! 1:1 port of `plugins/conversations/redact.py`: phone numbers, citizen ids, long digit strings,
//! emails, links, street addresses, and display names / honorific-followed names.

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;

pub const PLACE_WORDS: &str =
    "đường|phố|ngõ|ngách|hẻm|kiệt|phường|xã|quận|huyện|thôn|xóm|khu phố|tổ dân phố|chung cư";
pub const HONORIFICS: &str = "anh|chị|em|cô|chú|bác|ông|bà|bạn|cháu|mẹ|ba|bố|dì|cậu|mợ|thím";
pub const MIN_NAME_CHARS: usize = 2;

pub const PHONE_MARK: &str = "[số điện thoại]";
pub const ID_MARK: &str = "[số giấy tờ]";
pub const NUMBER_MARK: &str = "[dãy số]";
pub const EMAIL_MARK: &str = "[email]";
pub const LINK_MARK: &str = "[liên kết]";
pub const ADDRESS_MARK: &str = "[địa chỉ]";
pub const NAME_MARK: &str = "[tên]";

fn link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)https?://\S+|www\.\S+").expect("valid link regex"))
}

fn email_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[\w.+-]+@[\w-]+\.[\w.-]+").expect("valid email regex"))
}

fn digit_run_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\d+").expect("valid digit run regex"))
}

fn address_head_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        let pat = format!(
            r"(?i)(?:\b\d+[A-Za-z]?(?:/\d+[A-Za-z]?)*\s+)?\b(?:{PLACE_WORDS})\s+[\wÀ-ỹ]+"
        );
        Regex::new(&pat).expect("valid address head regex")
    })
}

fn address_next_word_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s+([\wÀ-ỹ]+)").expect("valid address next word regex"))
}

fn place_word_prefix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        let pat = format!(r"(?i)^(?:{PLACE_WORDS})\b");
        Regex::new(&pat).expect("valid place word prefix regex")
    })
}

#[inline]
fn is_digit_char(ch: char) -> bool {
    ch.is_numeric()
}

fn prev_char_is_digit(s: &str, byte_idx: usize) -> bool {
    s[..byte_idx]
        .chars()
        .next_back()
        .is_some_and(is_digit_char)
}

fn next_char_is_digit(s: &str, byte_idx: usize) -> bool {
    s[byte_idx..].chars().next().is_some_and(is_digit_char)
}

/// Replaces `(?<!\d)\d{12}(?!\d)` with `ID_MARK`.
fn replace_citizen_id(text: &str) -> String {
    digit_run_re()
        .replace_all(text, |caps: &regex::Captures<'_>| {
            let m = caps.get(0).expect("group 0");
            if m.as_str().chars().count() == 12 {
                ID_MARK.to_string()
            } else {
                m.as_str().to_string()
            }
        })
        .into_owned()
}

/// Replaces `(?<!\d)(?:\+?84|0)(?:[\s.-]?\d){8,10}(?!\d)` with `PHONE_MARK`,
/// preserving Python's greedy-then-backtrack matching on `{8,10}`.
fn replace_phone(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;

    while cursor < text.len() {
        let mut matched_end: Option<usize> = None;

        if !prev_char_is_digit(text, cursor) {
            let tail = &text[cursor..];
            let prefix_len = if tail.starts_with("+84") {
                Some(3)
            } else if tail.starts_with("84") {
                Some(2)
            } else if tail.starts_with('0') {
                Some(1)
            } else {
                None
            };

            if let Some(plen) = prefix_len {
                let mut pos = cursor + plen;
                let mut ends = [0usize; 11];
                let mut count = 0usize;

                while count < 10 && pos < text.len() {
                    let rest = &text[pos..];
                    let mut chars = rest.chars();
                    let Some(first) = chars.next() else {
                        break;
                    };
                    if is_digit_char(first) {
                        pos += first.len_utf8();
                        count += 1;
                        ends[count] = pos;
                    } else if first.is_whitespace() || first == '.' || first == '-' {
                        if let Some(second) = chars.next() {
                            if is_digit_char(second) {
                                pos += first.len_utf8() + second.len_utf8();
                                count += 1;
                                ends[count] = pos;
                            } else {
                                break;
                            }
                        } else {
                            break;
                        }
                    } else {
                        break;
                    }
                }

                // Backtrack greedily from count down to 8 to satisfy (?!\d)
                for k in (8..=count).rev() {
                    let end = ends[k];
                    if !next_char_is_digit(text, end) {
                        matched_end = Some(end);
                        break;
                    }
                }
            }
        }

        if let Some(end) = matched_end {
            out.push_str(PHONE_MARK);
            cursor = end;
        } else {
            let ch = text[cursor..].chars().next().expect("non-empty tail");
            out.push(ch);
            cursor += ch.len_utf8();
        }
    }

    out
}

/// Replaces `(?<!\d)\d(?:[\s-]?\d){9,}(?!\d)` with `NUMBER_MARK`.
fn replace_long_number(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;

    while cursor < text.len() {
        let mut matched_end: Option<usize> = None;
        let ch = text[cursor..].chars().next().expect("non-empty tail");

        if is_digit_char(ch) && !prev_char_is_digit(text, cursor) {
            let mut pos = cursor + ch.len_utf8();
            let mut ends: Vec<usize> = Vec::new();

            while pos < text.len() {
                let rest = &text[pos..];
                let mut chars = rest.chars();
                let Some(first) = chars.next() else {
                    break;
                };
                if is_digit_char(first) {
                    pos += first.len_utf8();
                    ends.push(pos);
                } else if first.is_whitespace() || first == '-' {
                    if let Some(second) = chars.next() {
                        if is_digit_char(second) {
                            pos += first.len_utf8() + second.len_utf8();
                            ends.push(pos);
                        } else {
                            break;
                        }
                    } else {
                        break;
                    }
                } else {
                    break;
                }
            }

            if ends.len() >= 9 {
                for &end in ends[8..].iter().rev() {
                    if !next_char_is_digit(text, end) {
                        matched_end = Some(end);
                        break;
                    }
                }
            }
        }

        if let Some(end) = matched_end {
            out.push_str(NUMBER_MARK);
            cursor = end;
        } else {
            out.push(ch);
            cursor += ch.len_utf8();
        }
    }

    out
}

/// Replaces Vietnamese street/administrative addresses matching Python's `ADDRESS` pattern.
fn replace_address(text: &str) -> String {
    let head_re = address_head_re();
    let next_re = address_next_word_re();
    let place_re = place_word_prefix_re();

    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;

    while cursor < text.len() {
        let Some(m) = head_re.find_at(text, cursor) else {
            out.push_str(&text[cursor..]);
            break;
        };
        out.push_str(&text[cursor..m.start()]);
        let mut end = m.end();

        // Extend by up to 2 trailing words not starting a new PLACE_WORDS token
        for _ in 0..2 {
            let tail = &text[end..];
            let Some(caps) = next_re.captures(tail) else {
                break;
            };
            let word_match = caps.get(1).expect("capture group 1");
            let word_start_in_tail = word_match.start();
            if place_re.is_match(&tail[word_start_in_tail..]) {
                break;
            }
            end += caps.get(0).expect("group 0").end();
        }

        out.push_str(ADDRESS_MARK);
        cursor = end;
    }

    out
}

fn name_parts<'a, I>(names: I) -> Vec<String>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut found: HashSet<String> = HashSet::new();
    for name in names {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            found.insert(trimmed.to_string());
        }
        for part in trimmed.split_whitespace() {
            let p = part.trim();
            if !p.is_empty() {
                found.insert(p.to_string());
            }
        }
    }
    let mut parts: Vec<String> = found
        .into_iter()
        .filter(|p| p.chars().count() >= MIN_NAME_CHARS)
        .collect();
    parts.sort_by(|a, b| {
        b.chars()
            .count()
            .cmp(&a.chars().count())
            .then_with(|| a.cmp(b))
    });
    parts
}

/// Returns `text` with personal details replaced by Vietnamese placeholder marks.
pub fn mask<S: AsRef<str>>(text: &str, names: &[S]) -> String {
    let masked = link_re().replace_all(text, LINK_MARK);
    let masked = email_re().replace_all(&masked, EMAIL_MARK);
    let masked = replace_citizen_id(&masked);
    let masked = replace_phone(&masked);
    let masked = replace_long_number(&masked);
    let mut masked = replace_address(&masked);

    let name_refs: Vec<&str> = names.iter().map(AsRef::as_ref).collect();
    let parts = name_parts(name_refs.iter().copied());
    if parts.is_empty() {
        return masked;
    }

    let mut whole_set: HashSet<String> = HashSet::new();
    for name in &name_refs {
        let trimmed = name.trim();
        if trimmed.split_whitespace().count() > 1 {
            whole_set.insert(trimmed.to_string());
        }
    }
    let mut whole: Vec<String> = whole_set.into_iter().collect();
    whole.sort_by(|a, b| {
        b.chars()
            .count()
            .cmp(&a.chars().count())
            .then_with(|| a.cmp(b))
    });

    for name in &whole {
        let pat = format!(r"(?i){}", regex::escape(name));
        if let Ok(re) = Regex::new(&pat) {
            masked = re.replace_all(&masked, NAME_MARK).into_owned();
        }
    }

    let alternatives = parts
        .iter()
        .map(|p| regex::escape(p))
        .collect::<Vec<_>>()
        .join("|");
    let hon_pat = format!(r"(?i)\b({HONORIFICS})(\s+)(?:{alternatives})\b");
    if let Ok(re) = Regex::new(&hon_pat) {
        let replacement = format!("${{1}}${{2}}{NAME_MARK}");
        masked = re.replace_all(&masked, replacement.as_str()).into_owned();
    }

    masked
}
