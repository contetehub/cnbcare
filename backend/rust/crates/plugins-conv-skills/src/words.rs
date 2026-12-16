//! The words a scenario search matches on: Vietnamese folded to plain letters, and the pairs of neighbours.
//!
//! Matches `plugins/conversations/words.py` 1:1 ("Kế hoạch TUẦN" -> ke, hoach, tuan, kehoach, hoachtuan).

use std::collections::HashSet;

pub const MAX_QUERY_TERMS: usize = 24;

/// Words that carry no question: a message made of these alone is not worth keeping.
pub const SOCIAL: &[&str] = &[
    "chao", "alo", "hi", "hello", "da", "vang", "uh", "ok", "oke", "okay", "cam", "on", "nhe",
    "nha", "nhen", "oi", "xin", "a", "ah", "ha", "di", "la", "the", "nao", "co", "khong", "anh",
    "chi", "em", "ban", "cho", "minh", "toi",
];

#[inline]
pub fn is_social(word: &str) -> bool {
    SOCIAL.contains(&word)
}

#[inline]
fn is_combining_mark(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F
    )
}

#[inline]
fn fold_char(ch: char) -> char {
    match ch {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' | 'ǎ' | 'ǻ' | 'ȁ' | 'ȃ' | 'ȧ'
        | 'ạ' | 'ả' | 'ấ' | 'ầ' | 'ẩ' | 'ẫ' | 'ậ' | 'ắ' | 'ằ' | 'ẳ' | 'ẵ' | 'ặ' => 'a',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' | 'ȅ' | 'ȇ' | 'ẹ' | 'ẻ' | 'ẽ'
        | 'ế' | 'ề' | 'ể' | 'ễ' | 'ệ' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' | 'ǐ' | 'ȉ' | 'ȋ' | 'ỉ' | 'ị' => 'i',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ō' | 'ŏ' | 'ő' | 'ơ' | 'ǒ' | 'ǫ' | 'ǭ' | 'ǿ' | 'ȍ'
        | 'ȏ' | 'ȫ' | 'ȭ' | 'ȯ' | 'ȱ' | 'ọ' | 'ỏ' | 'ố' | 'ồ' | 'ổ' | 'ỗ' | 'ộ' | 'ớ' | 'ờ'
        | 'ở' | 'ỡ' | 'ợ' => 'o',
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ư' | 'ǔ' | 'ǖ' | 'ǘ'
        | 'ǚ' | 'ǜ' | 'ȕ' | 'ȗ' | 'ụ' | 'ủ' | 'ứ' | 'ừ' | 'ử' | 'ữ' | 'ự' => 'u',
        'ý' | 'ÿ' | 'ŷ' | 'ȳ' | 'ỳ' | 'ỵ' | 'ỷ' | 'ỹ' => 'y',
        'đ' | 'ď' | 'ð' => 'd',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ĥ' => 'h',
        'ĵ' => 'j',
        'ķ' => 'k',
        'ĺ' | 'ļ' | 'ľ' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' => 's',
        'ţ' | 'ť' => 't',
        'ŵ' | 'ẁ' | 'ẃ' | 'ẅ' => 'w',
        'ź' | 'ż' | 'ž' => 'z',
        other => other,
    }
}

/// Lower case, without Vietnamese marks.
pub fn fold(text: &str) -> String {
    let lowered = text.to_lowercase();
    let mut out = String::with_capacity(lowered.len());
    for ch in lowered.chars() {
        if is_combining_mark(ch) {
            continue;
        }
        out.push(fold_char(ch));
    }
    out
}

/// ASCII lowercase alphanumeric tokens extracted from `fold(text)`.
pub fn words(text: &str) -> Vec<String> {
    let folded = fold(text);
    let mut result = Vec::new();
    let mut current = String::new();
    for ch in folded.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            current.push(ch);
        } else if !current.is_empty() {
            result.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        result.push(current);
    }
    result
}

/// The folded words and each pair of neighbours joined, in order and without repeats.
pub fn terms(text: &str) -> Vec<String> {
    let found = words(text);
    dedup_with_bigrams(&found)
}

/// The terms of a question without the words every question has, at most `MAX_QUERY_TERMS`.
pub fn query_terms(question: &str) -> Vec<String> {
    let kept: Vec<String> = words(question)
        .into_iter()
        .filter(|w| !is_social(w))
        .collect();
    let mut out = dedup_with_bigrams(&kept);
    out.truncate(MAX_QUERY_TERMS);
    out
}

/// The words of a text that say something (not greetings or thanks).
pub fn meaningful(text: &str) -> Vec<String> {
    words(text)
        .into_iter()
        .filter(|w| !is_social(w))
        .collect()
}

fn dedup_with_bigrams(tokens: &[String]) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::with_capacity(tokens.len() * 2);
    let mut out = Vec::with_capacity(tokens.len() * 2);
    for w in tokens {
        if seen.insert(w.clone()) {
            out.push(w.clone());
        }
    }
    for pair in tokens.windows(2) {
        let joined = format!("{}{}", pair[0], pair[1]);
        if seen.insert(joined.clone()) {
            out.push(joined);
        }
    }
    out
}
