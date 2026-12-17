//! Pure text helpers of the staff guide: article summary, Markdown passage splitter, and
//! accent-insensitive Vietnamese Okapi BM25 ranking ("Hỏi Pema").
//!
//! Ported 1:1 from `pema/clinic/actions/guide_text.py`.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};

use crm_crypto::bo_dau_tieng_viet;

pub const BM25_K1: f64 = 1.2;
pub const BM25_B: f64 = 0.75;
pub const BM25_IDF_FLOOR: f64 = 1e-6;

pub const SUMMARY_MAX: usize = 240;
pub const PASSAGE_MAX: usize = 700;
pub const MAX_QUESTION_WORDS: usize = 24;

static WORD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\W_]+").expect("valid word regex"));
static HEADING_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s{0,3}#{1,6}\s+(.*?)\s*#*\s*$").expect("valid heading regex"));
static MARKUP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[*_`>]+|\[([^\]]*)\]\([^)]*\)").expect("valid markdown markup regex")
});
static LIST_MARK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(?:[-*+]|\d+[.)])\s+").expect("valid list mark regex"));

/// Vietnamese question stop words that carry no topic signal.
const STOP_WORDS: &[&str] = &[
    "la", "va", "cua", "the", "nao", "gi", "khi", "nhu", "co", "khong", "de", "cho", "toi",
    "minh", "lam", "sao", "ra", "bi", "o", "trong", "mot", "cac", "nhung", "duoc", "se", "da",
    "thi", "ma", "hay", "hoac", "voi", "tu", "den", "xin", "vui", "long",
];

fn is_stop_word(word: &str) -> bool {
    STOP_WORDS.contains(&word)
}

/// Folded tokens of Vietnamese text (using `crm_crypto::bo_dau_tieng_viet`).
pub fn tach_tu_khoa(cau_hoi: &str) -> Vec<String> {
    let folded = bo_dau_tieng_viet(cau_hoi);
    WORD_RE
        .find_iter(&folded)
        .map(|m| m.as_str().to_string())
        .collect()
}

/// `ln((N - n + 0.5) / (n + 0.5))`, floored at [`BM25_IDF_FLOOR`].
pub fn idf_bm25(tong_doan: usize, so_doan_chua_tu: usize) -> f64 {
    let n = tong_doan as f64;
    let df = so_doan_chua_tu as f64;
    (((n - df + 0.5) / (df + 0.5)).ln()).max(BM25_IDF_FLOOR)
}

/// Okapi BM25 score of one passage (folded lowercase tokens) against the question words.
pub fn diem_bm25(
    tu_khoa: &[String],
    tokens_doan: &[String],
    idf_theo_tu: &HashMap<String, f64>,
    do_dai_trung_binh: f64,
) -> f64 {
    if tokens_doan.is_empty() {
        return 0.0;
    }
    let mut tan_suat: HashMap<&str, usize> = HashMap::new();
    for tok in tokens_doan {
        *tan_suat.entry(tok.as_str()).or_insert(0) += 1;
    }
    let dl = tokens_doan.len() as f64;
    let avg_dl = do_dai_trung_binh.max(1e-9);
    let mut diem = 0.0;
    for tu in tu_khoa {
        let tf = *tan_suat.get(tu.as_str()).unwrap_or(&0);
        if tf == 0 {
            continue;
        }
        let tf_f = tf as f64;
        let idf = idf_theo_tu.get(tu.as_str()).copied().unwrap_or(0.0);
        let mau = tf_f + BM25_K1 * (1.0 - BM25_B + BM25_B * dl / avg_dl);
        diem += idf * tf_f * (BM25_K1 + 1.0) / mau;
    }
    diem
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Passage {
    pub heading: String,
    pub text: String,
}

fn plain_line(line: &str) -> String {
    MARKUP_RE
        .replace_all(line, |caps: &Captures<'_>| {
            caps.get(1).map_or("", |m| m.as_str()).to_string()
        })
        .trim()
        .to_string()
}

/// Truncate a UTF-8 string to at most `max_chars` Unicode scalar values.
pub(crate) fn take_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

/// First non-heading paragraph as plain text, cut to [`SUMMARY_MAX`] characters.
pub fn summary_of(body: &str) -> String {
    let mut paragraph: Vec<String> = Vec::new();
    for raw in body.lines() {
        let line = raw.trim();
        if line.is_empty() {
            if !paragraph.is_empty() {
                break;
            }
            continue;
        }
        if HEADING_RE.is_match(line) {
            if !paragraph.is_empty() {
                break;
            }
            continue;
        }
        let stripped = LIST_MARK_RE.replace(line, "");
        let cleaned = plain_line(&stripped);
        if !cleaned.is_empty() {
            paragraph.push(cleaned);
        }
    }
    let text = paragraph.join(" ");
    if text.chars().count() <= SUMMARY_MAX {
        text
    } else {
        let prefix = take_chars(&text, SUMMARY_MAX - 1);
        format!("{}…", prefix.trim_end())
    }
}

/// Split a Markdown section body on blank lines or before list-item lines (matching Python's
/// `re.split(r"\n\s*\n|\n(?=\s*(?:[-*+]|\d+[.)])\s)", block)`).
fn split_block_pieces(block: &str) -> Vec<String> {
    let mut pieces: Vec<String> = Vec::new();
    let mut current = String::new();

    for line in block.lines() {
        if line.trim().is_empty() {
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                pieces.push(trimmed.to_string());
            }
            current.clear();
            continue;
        }
        if LIST_MARK_RE.is_match(line) && !current.is_empty() {
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                pieces.push(trimmed.to_string());
            }
            current.clear();
        }
        if !current.is_empty() {
            current.push('\n');
        }
        current.push_str(line);
    }

    let trimmed = current.trim();
    if !trimmed.is_empty() {
        pieces.push(trimmed.to_string());
    }
    pieces
}

/// Split a Markdown document into passages per heading section, cutting sections longer than
/// [`PASSAGE_MAX`] characters at paragraph or list-item breaks.
pub fn split_passages(body: &str) -> Vec<Passage> {
    let mut sections: Vec<(String, Vec<String>)> = vec![(String::new(), Vec::new())];
    for raw in body.lines() {
        if let Some(caps) = HEADING_RE.captures(raw) {
            let heading = plain_line(caps.get(1).map_or("", |m| m.as_str()));
            sections.push((heading, Vec::new()));
        } else if let Some(last) = sections.last_mut() {
            last.1.push(raw.trim_end().to_string());
        }
    }

    let mut passages = Vec::new();
    for (heading, lines) in sections {
        let block = lines.join("\n").trim().to_string();
        if block.is_empty() {
            continue;
        }
        let mut current = String::new();
        for piece in split_block_pieces(&block) {
            if piece.is_empty() {
                continue;
            }
            let current_len = current.chars().count();
            let piece_len = piece.chars().count();
            if !current.is_empty() && current_len + piece_len + 1 > PASSAGE_MAX {
                passages.push(Passage {
                    heading: heading.clone(),
                    text: current,
                });
                current = String::new();
            }
            if current.is_empty() {
                current = piece;
            } else {
                current.push('\n');
                current.push_str(&piece);
            }
        }
        if !current.is_empty() {
            passages.push(Passage {
                heading,
                text: take_chars(&current, PASSAGE_MAX),
            });
        }
    }
    passages
}

/// Extract normalized, deduplicated query tokens (filtering stop words unless none remain).
pub fn question_words(question: &str) -> Vec<String> {
    let words: Vec<String> = tach_tu_khoa(question)
        .into_iter()
        .map(|w| w.to_lowercase())
        .collect();
    let useful: Vec<String> = words
        .iter()
        .filter(|w| !is_stop_word(w.as_str()) && w.chars().count() > 1)
        .cloned()
        .collect();
    let source = if useful.is_empty() { words } else { useful };

    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for w in source {
        if seen.insert(w.clone()) {
            out.push(w);
            if out.len() == MAX_QUESTION_WORDS {
                break;
            }
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scored {
    pub index: usize,
    pub score: f64,
}

/// BM25 over `documents`; matching words in `titles[i]` add half their IDF weight again.
/// Documents with score <= 0 are dropped; remaining results are sorted best-first, ties by index.
pub fn rank(words: &[String], documents: &[String], titles: Option<&[String]>) -> Vec<Scored> {
    if words.is_empty() || documents.is_empty() {
        return Vec::new();
    }
    let folded: Vec<Vec<String>> = documents
        .iter()
        .map(|d| {
            tach_tu_khoa(d)
                .into_iter()
                .map(|t| t.to_lowercase())
                .collect()
        })
        .collect();
    let n = folded.len();
    let total_len: usize = folded.iter().map(Vec::len).sum();
    let average = total_len as f64 / n as f64;

    let mut idf: HashMap<String, f64> = HashMap::with_capacity(words.len());
    for word in words {
        let containing = folded
            .iter()
            .filter(|tokens| tokens.iter().any(|t| t == word))
            .count();
        idf.insert(word.clone(), idf_bm25(n, containing));
    }

    let title_tokens: Vec<HashSet<String>> = match titles {
        Some(ts) => ts
            .iter()
            .map(|t| {
                tach_tu_khoa(t)
                    .into_iter()
                    .map(|x| x.to_lowercase())
                    .collect()
            })
            .collect(),
        None => vec![HashSet::new(); documents.len()],
    };

    let mut scored = Vec::new();
    for (index, tokens) in folded.iter().enumerate() {
        let mut score = diem_bm25(words, tokens, &idf, average);
        if score <= 0.0 {
            continue;
        }
        if let Some(tset) = title_tokens.get(index) {
            for w in words {
                if tset.contains(w.as_str()) {
                    score += 0.5 * idf.get(w.as_str()).copied().unwrap_or(0.0);
                }
            }
        }
        scored.push(Scored { index, score });
    }

    scored.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.index.cmp(&b.index))
    });
    scored
}
