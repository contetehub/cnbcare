//! Pure Vietnamese text folding, keyword/bigram extraction, query synonym expansion,
//! service recognition, and hashing helpers.

use std::collections::HashSet;

use sha2::{Digest, Sha256};

use crate::models::Service;

pub const MAX_QUERY_TERMS: usize = 40;

const STOPWORDS: &[&str] = &[
    "a", "ah", "anh", "ba", "bao", "ban", "bi", "bo", "cac", "cai", "can", "cho", "chi", "chua",
    "co", "con", "cua", "cung", "da", "dang", "day", "de", "den", "deu", "di", "do", "duoc", "em",
    "gi", "gio", "hay", "hoac", "hoi", "khi", "khong", "la", "lai", "lam", "len", "luc", "ma",
    "minh", "mot", "muon", "nao", "nay", "neu", "nhe", "nhieu", "nhu", "nhung", "no", "o", "oi",
    "ong", "roi", "sao", "se", "tai", "the", "thi", "thoi", "toi", "tren", "trong", "tu", "va",
    "vay", "ve", "vi", "voi", "xin",
];

const QUERY_SYNONYMS: &[(&str, &[&str])] = &[
    ("bao nhieu tien", &["gia"]),
    ("het bao nhieu", &["gia"]),
    ("chi phi", &["gia"]),
    ("khieu nai", &["phan anh"]),
    ("phan nan", &["phan anh"]),
    ("o dau", &["dia chi", "chi nhanh"]),
    ("may gio", &["gio mo cua"]),
    ("kem", &["san pham"]),
    ("giam gia", &["khuyen mai", "uu dai"]),
    ("coc", &["dat coc"]),
    ("doi lich", &["doi lich", "huy lich"]),
    ("lau khong", &["thoi gian"]),
];

const SPOKEN_ONLY: &[(&str, &str)] = &[
    ("bao nhieu tien", "bao nhieu"),
    ("het bao nhieu tien", "bao nhieu"),
];

fn is_combining_mark(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F
    )
}

fn fold_base_char(ch: char) -> char {
    match ch {
        'à' | 'á' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ằ' | 'ắ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ầ' | 'ấ'
        | 'ẩ' | 'ẫ' | 'ậ' | 'ä' | 'å' | 'ā' | 'ą' => 'a',
        'đ' | 'ď' => 'd',
        'è' | 'é' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ề' | 'ế' | 'ể' | 'ễ' | 'ệ' | 'ë' | 'ē' | 'ę'
        | 'ě' => 'e',
        'ì' | 'í' | 'ỉ' | 'ĩ' | 'ị' | 'î' | 'ï' | 'ī' | 'į' => 'i',
        'ò' | 'ó' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ồ' | 'ố' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ờ' | 'ớ'
        | 'ở' | 'ỡ' | 'ợ' | 'ö' | 'ø' | 'ō' => 'o',
        'ù' | 'ú' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ừ' | 'ứ' | 'ử' | 'ữ' | 'ự' | 'û' | 'ü' | 'ū'
        | 'ů' => 'u',
        'ỳ' | 'ý' | 'ỷ' | 'ỹ' | 'ỵ' | 'ÿ' => 'y',
        'ç' | 'ć' | 'č' => 'c',
        'ñ' | 'ń' | 'ň' => 'n',
        'ś' | 'š' => 's',
        'ź' | 'ż' | 'ž' => 'z',
        'ł' => 'l',
        'ř' => 'r',
        'ť' => 't',
        other => other,
    }
}

/// Lowercase, without Vietnamese diacritics (`đ` -> `d`), matching Python `text.fold`.
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for lower in text.to_lowercase().chars() {
        if is_combining_mark(lower) {
            continue;
        }
        out.push(fold_base_char(lower));
    }
    out
}

/// ASCII alphanumeric tokens from folded text (`[a-z0-9]+`).
pub fn words(text: &str) -> Vec<String> {
    let folded = fold(text);
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in folded.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            cur.push(ch);
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn is_stopword(word: &str) -> bool {
    STOPWORDS.binary_search(&word).is_ok()
}

/// Folded words plus joined adjacent bigrams (`"tri"` + `"nam"` -> `"trinam"`).
pub fn terms(text: &str, drop_stopwords: bool) -> Vec<String> {
    let found = words(text);
    let mut out = Vec::with_capacity(found.len() * 2);
    if !drop_stopwords {
        out.extend(found.iter().cloned());
        for pair in found.windows(2) {
            let mut bigram = String::with_capacity(pair[0].len() + pair[1].len());
            bigram.push_str(&pair[0]);
            bigram.push_str(&pair[1]);
            out.push(bigram);
        }
        return out;
    }

    for w in &found {
        if !is_stopword(w) {
            out.push(w.clone());
        }
    }
    for pair in found.windows(2) {
        if !(is_stopword(&pair[0]) && is_stopword(&pair[1])) {
            let mut bigram = String::with_capacity(pair[0].len() + pair[1].len());
            bigram.push_str(&pair[0]);
            bigram.push_str(&pair[1]);
            out.push(bigram);
        }
    }
    out
}

/// Distinct query terms of a question with synonym expansion and spoken-only stripping,
/// capped at `MAX_QUERY_TERMS`.
pub fn query_terms(question: &str) -> Vec<String> {
    let folded = format!(" {} ", words(question).join(" "));
    let mut extra = Vec::new();
    for (phrase, said) in QUERY_SYNONYMS {
        let needle = format!(" {phrase} ");
        if folded.contains(&needle) {
            for word in *said {
                extra.push(*word);
            }
        }
    }
    let mut plain = folded;
    for (phrase, kept) in SPOKEN_ONLY {
        let from = format!(" {phrase} ");
        let to = format!(" {kept} ");
        plain = plain.replace(&from, &to);
    }

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for term in terms(&plain, true)
        .into_iter()
        .chain(terms(&extra.join(" "), false))
    {
        if seen.insert(term.clone()) {
            out.push(term);
            if out.len() >= MAX_QUERY_TERMS {
                break;
            }
        }
    }
    out
}

/// Recognises enabled service codes whose name or aliases appear as whole folded words in `text`.
pub fn recognise(text: &str, services: &[Service]) -> Vec<String> {
    let folded = format!(" {} ", words(text).join(" "));
    let mut out = Vec::new();
    for service in services {
        if !service.enabled {
            continue;
        }
        let matched = std::iter::once(service.name.as_str())
            .chain(service.aliases.iter().map(String::as_str))
            .filter_map(|raw| {
                let norm = words(raw).join(" ");
                if norm.is_empty() {
                    None
                } else {
                    Some(norm)
                }
            })
            .any(|name| folded.contains(&format!(" {name} ")));
        if matched {
            out.push(service.code.clone());
        }
    }
    out
}

/// SHA-256 hex digest of exact text (no stripping), matching `kb_embedding.text_hash`.
pub fn text_hash(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn embed_text_of(title: &str, path: &str, body: &str) -> String {
    format!("{title}\n{path}\n\n{body}")
}

/// UTF-8 safe prefix slice of at most `max_chars` Unicode scalar values.
pub fn truncate_chars(text: &str, max_chars: usize) -> &str {
    match text.char_indices().nth(max_chars) {
        Some((idx, _)) => &text[..idx],
        None => text,
    }
}

/// Collapses Unicode whitespace runs into single ASCII spaces after folding.
pub fn fold_collapsed(text: &str) -> String {
    fold(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
