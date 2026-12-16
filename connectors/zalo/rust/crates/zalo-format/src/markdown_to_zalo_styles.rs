//! Converts markdown text into plain text + normalized Zalo `TextStyle` spans
//! with UTF-16 code-unit offsets.

use std::sync::OnceLock;

use regex::{Captures, Regex};

use crate::markdown_inline_styles::{ap_dung_inline, MOC};
use crate::multiline_markup_per_line::rai_dinh_dang_nhieu_dong;
use crate::normalize_zalo_styles::{chuan_hoa_styles, make_style, ZaloTextStyle};
use crate::text_style::TextStyle;
use crate::utf16_text::{
    is_js_whitespace, js_trim, js_trim_end, js_trim_start, utf16_len, JS_NOT_S, JS_S, JS_WS_CHARS,
};

/// Result of markdown-to-Zalo rich-text conversion: plain text and UTF-16 style spans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KetQuaDinhDang {
    pub text: String,
    pub styles: Vec<TextStyle>,
}

fn tieu_de_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\A(#{1,6})[ \t]+([^\n\r\u{2028}\u{2029}]+)\z")
            .expect("valid heading regex")
    })
}

fn danh_sach_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        let pat = format!(r"\A{JS_S}*(?:[-*+]|[0-9]+\.)[ \t]+{JS_NOT_S}");
        Regex::new(&pat).expect("valid list item regex")
    })
}

fn rao_cung_dong_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"```([^\n`]*)```").expect("valid inline code fence regex"))
}

fn link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        let pat = format!(
            r"\[([^\]\n]+)\]\((https?://[^{JS_WS_CHARS})]+|mailto:[^{JS_WS_CHARS})]+|tel:[^{JS_WS_CHARS})]+)\)"
        );
        Regex::new(&pat).expect("valid rich-text link regex")
    })
}

/// Returns `true` if `dong` is a bullet or numbered list item.
pub fn la_dong_danh_sach(dong: Option<&str>) -> bool {
    dong.is_some_and(|d| danh_sach_re().is_match(d))
}

/// Returns `true` if `dong` ends with `:` (introductory lead-in line before a list).
pub fn la_cau_dan(dong: Option<&str>) -> bool {
    dong.is_some_and(|d| {
        let s = js_trim_end(d);
        !s.is_empty() && s.ends_with(':')
    })
}

/// Returns `true` if `dong` is a block heading line.
pub fn la_dong_khoi(dong: Option<&str>) -> bool {
    dong.is_some_and(|d| tieu_de_re().is_match(d))
}

fn la_dong_ke_bang(dong: &str) -> bool {
    dong.contains("--")
        && dong
            .chars()
            .all(|c| matches!(c, '-' | ':' | '|') || is_js_whitespace(c))
}

fn thay_link(text: &str) -> String {
    link_re()
        .replace_all(text, |caps: &Captures<'_>| {
            let chu = &caps[1];
            let url = &caps[2];
            if js_trim(chu) == js_trim(url) {
                url.to_string()
            } else {
                format!("{chu} ({url})")
            }
        })
        .into_owned()
}

/// Converts markdown text to plain text plus normalized Zalo `TextStyle` spans
/// (offsets measured in UTF-16 code units).
pub fn markdown_sang_style_zalo(input_text: &str) -> KetQuaDinhDang {
    let cleaned_moc = if input_text.contains(MOC) {
        input_text.replace(MOC, "")
    } else {
        input_text.to_string()
    };

    // Inline fenced code: strip fence, preserve content.
    let no_inline_fence = rao_cung_dong_re()
        .replace_all(&cleaned_moc, |caps: &Captures<'_>| caps[1].to_string())
        .into_owned();

    // Spread multiline `**` and color/underline tags onto individual lines before splitting.
    let src = rai_dinh_dang_nhieu_dong(&no_inline_fence);

    let dongs: Vec<&str> = src.split('\n').collect();
    let mut phan = String::with_capacity(src.len());
    let mut styles: Vec<TextStyle> = Vec::new();
    let mut con_tro: usize = 0;
    let mut trong_khoi_code = false;

    for (i, &dong) in dongs.iter().enumerate() {
        // Code fence line toggles code-block mode and disappears from output.
        if js_trim_start(dong).starts_with("```") {
            trong_khoi_code = !trong_khoi_code;
            continue;
        }

        // Inside fenced code block: emit verbatim without heading/inline processing.
        if trong_khoi_code {
            phan.push_str(dong);
            con_tro += utf16_len(dong);
            if i < dongs.len() - 1 {
                phan.push('\n');
                con_tro += 1;
            }
            continue;
        }

        // Markdown table separator line: drop completely.
        if la_dong_ke_bang(dong) {
            continue;
        }

        // Blank line rules: drop immediately after heading, or between lead-in `:` line and list.
        if js_trim(dong).is_empty() {
            let truoc = if i > 0 { Some(dongs[i - 1]) } else { None };
            let sau = dongs.get(i + 1).copied();
            if la_dong_khoi(truoc) {
                continue;
            }
            if la_cau_dan(truoc) && la_dong_danh_sach(sau) && !la_dong_danh_sach(truoc) {
                continue;
            }
        }

        let dong_link = thay_link(dong.trim_end_matches([' ', '\t']));

        let m_tieu_de = tieu_de_re().captures(&dong_link);
        let noi_dung = match &m_tieu_de {
            Some(caps) => js_trim_end(&caps[2]),
            None => dong_link.as_str(),
        };

        let (da_inline, spans) = ap_dung_inline(noi_dung);
        let da_inline_utf16 = utf16_len(&da_inline);
        phan.push_str(&da_inline);

        if da_inline_utf16 > 0 {
            if m_tieu_de.is_some() {
                styles.push(make_style(con_tro, da_inline_utf16, ZaloTextStyle::Big));
                styles.push(make_style(con_tro, da_inline_utf16, ZaloTextStyle::Bold));
            }
            for s in spans {
                if s.length > 0 {
                    styles.push(make_style(con_tro + s.start, s.length, s.style));
                }
            }
        }

        con_tro += da_inline_utf16;
        if i < dongs.len() - 1 {
            phan.push('\n');
            con_tro += 1;
        }
    }

    KetQuaDinhDang {
        text: phan,
        styles: chuan_hoa_styles(styles),
    }
}
