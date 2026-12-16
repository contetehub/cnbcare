//! Translates inline markdown and color/underline tags on a single line into plain text
//! plus relative UTF-16 `SpanInline` spans.

use std::sync::OnceLock;

use regex::{Captures, Regex};

use crate::normalize_zalo_styles::ZaloTextStyle;
use crate::utf16_text::utf16_len;

/// Sentinel marker character used for multi-pass tokenization.
pub const MOC: char = '\u{0001}';
const MOC_BYTE: u8 = 0x01;

/// A style span relative to the start of the line (offsets in UTF-16 code units).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpanInline {
    pub start: usize,
    pub length: usize,
    pub style: ZaloTextStyle,
}

struct MucDaCat {
    noi_dung: String,
    style: ZaloTextStyle,
}

#[inline]
const fn is_word_or_star(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == '*'
}

fn bold_italic_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\*\*\*([^*\n]+)\*\*\*").expect("valid bold-italic regex"))
}

fn bold_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\*\*([^*\n]+)\*\*").expect("valid bold regex"))
}

fn strike_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"~~([^~\n]+)~~").expect("valid strikethrough regex"))
}

fn code_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"`([^`\n]+)`").expect("valid inline code regex"))
}

fn red_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i-u:<do>)([^<\n]+)(?i-u:</do>)").expect("valid <do> regex"))
}

fn orange_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i-u:<cam>)([^<\n]+)(?i-u:</cam>)").expect("valid <cam> regex")
    })
}

fn yellow_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i-u:<vang>)([^<\n]+)(?i-u:</vang>)").expect("valid <vang> regex")
    })
}

fn green_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i-u:<xanh>)([^<\n]+)(?i-u:</xanh>)").expect("valid <xanh> regex")
    })
}

fn underline_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i-u:<gach>)([^<\n]+)(?i-u:</gach>)").expect("valid <gach> regex")
    })
}

fn replace_with_token(
    chuoi: &str,
    re: &Regex,
    style: ZaloTextStyle,
    cat: &mut Vec<MucDaCat>,
) -> String {
    re.replace_all(chuoi, |caps: &Captures<'_>| {
        let n = cat.len();
        cat.push(MucDaCat {
            noi_dung: caps[1].to_string(),
            style,
        });
        format!("{MOC}{n}{MOC}")
    })
    .into_owned()
}

/// Pure-Rust linear scanner for italic rule:
/// `(?<![*A-Za-z0-9_])\*(?!\*)([^*\n]+?)\*(?!\*)(?![A-Za-z0-9_])`.
fn replace_italic_with_token(chuoi: &str, cat: &mut Vec<MucDaCat>) -> String {
    if !chuoi.contains('*') {
        return chuoi.to_string();
    }
    let bytes = chuoi.as_bytes();
    let mut out = String::with_capacity(chuoi.len());
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'*'
            && chuoi[..i]
                .chars()
                .next_back()
                .map_or(true, |c| !is_word_or_star(c))
        {
            let c_start = i + 1;
            let mut j = c_start;
            while j < bytes.len() && bytes[j] != b'*' && bytes[j] != b'\n' {
                let ch = chuoi[j..].chars().next().unwrap();
                j += ch.len_utf8();
            }
            if j > c_start
                && j < bytes.len()
                && bytes[j] == b'*'
                && chuoi[j + 1..]
                    .chars()
                    .next()
                    .map_or(true, |c| !is_word_or_star(c))
            {
                let n = cat.len();
                cat.push(MucDaCat {
                    noi_dung: chuoi[c_start..j].to_string(),
                    style: ZaloTextStyle::Italic,
                });
                out.push(MOC);
                out.push_str(&n.to_string());
                out.push(MOC);
                i = j + 1;
                continue;
            }
        }
        let ch = chuoi[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn token_hoa(chuoi: &str, cat: &mut Vec<MucDaCat>) -> String {
    // Order matters: longer delimiters before shorter ones, italic after bold/code, then color tags.
    let tam = replace_with_token(chuoi, bold_italic_re(), ZaloTextStyle::Bold, cat);
    let tam = replace_with_token(&tam, bold_re(), ZaloTextStyle::Bold, cat);
    let tam = replace_with_token(&tam, strike_re(), ZaloTextStyle::StrikeThrough, cat);
    let tam = replace_with_token(&tam, code_re(), ZaloTextStyle::Bold, cat);
    let tam = replace_italic_with_token(&tam, cat);
    let tam = replace_with_token(&tam, red_re(), ZaloTextStyle::Red, cat);
    let tam = replace_with_token(&tam, orange_re(), ZaloTextStyle::Orange, cat);
    let tam = replace_with_token(&tam, yellow_re(), ZaloTextStyle::Yellow, cat);
    let tam = replace_with_token(&tam, green_re(), ZaloTextStyle::Green, cat);
    replace_with_token(&tam, underline_re(), ZaloTextStyle::Underline, cat)
}

fn tim_muc<'a>(cat: &'a [MucDaCat], so: &str) -> Option<&'a MucDaCat> {
    if so.is_empty() || so.len() > 9 || !so.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: usize = so.parse().ok()?;
    cat.get(n)
}

fn mo_rong(chuoi: &str, cat: &[MucDaCat], goc: usize, spans: &mut Vec<SpanInline>) -> String {
    let mut ra = String::with_capacity(chuoi.len());
    let mut do_dai_utf16 = 0usize;
    let mut i = 0usize;
    let bytes = chuoi.as_bytes();

    while i < bytes.len() {
        if bytes[i] != MOC_BYTE {
            let ch = chuoi[i..].chars().next().unwrap();
            ra.push(ch);
            do_dai_utf16 += ch.len_utf16();
            i += ch.len_utf8();
            continue;
        }
        let het_rel = chuoi[i + 1..].find(MOC);
        let muc = het_rel.and_then(|rel| tim_muc(cat, &chuoi[i + 1..i + 1 + rel]));
        match (het_rel, muc) {
            (Some(rel), Some(m)) => {
                let bat_dau = goc + do_dai_utf16;
                let trong = mo_rong(&m.noi_dung, cat, bat_dau, spans);
                let trong_utf16 = utf16_len(&trong);
                spans.push(SpanInline {
                    start: bat_dau,
                    length: trong_utf16,
                    style: m.style,
                });
                ra.push_str(&trong);
                do_dai_utf16 += trong_utf16;
                i = i + 1 + rel + 1;
            }
            _ => {
                ra.push(MOC);
                do_dai_utf16 += 1;
                i += 1;
            }
        }
    }
    ra
}

/// Translates inline markup on a single line into `(plain_text, spans)` with UTF-16 offsets.
pub fn ap_dung_inline(dong: &str) -> (String, Vec<SpanInline>) {
    let mut cat: Vec<MucDaCat> = Vec::new();
    let tam = token_hoa(dong, &mut cat);

    let mut k = 0usize;
    while k < cat.len() {
        let noi_dung = std::mem::take(&mut cat[k].noi_dung);
        let tokenized = token_hoa(&noi_dung, &mut cat);
        cat[k].noi_dung = tokenized;
        k += 1;
    }

    let mut spans: Vec<SpanInline> = Vec::new();
    let text = mo_rong(&tam, &cat, 0, &mut spans);
    (text, spans)
}
