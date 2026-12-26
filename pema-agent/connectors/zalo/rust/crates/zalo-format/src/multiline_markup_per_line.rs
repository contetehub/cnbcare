//! Spreads multi-line bold (`**...**`) and color/underline tags (`<cam>...</cam>`)
//! into per-line markup before line-by-line rich-text parsing.

use std::sync::OnceLock;

use regex::Regex;

use crate::utf16_text::{js_trim, js_trim_end};

/// Color/underline tag names — must match `markdown_inline_styles`.
pub const TEN_THE: &[&str] = &["do", "cam", "vang", "xanh", "gach"];

fn the_mo_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i-u:<(do|cam|vang|xanh|gach)>)").expect("valid opening tag regex")
    })
}

fn the_dong_re(ten: &str) -> &'static Regex {
    static DO_RE: OnceLock<Regex> = OnceLock::new();
    static CAM_RE: OnceLock<Regex> = OnceLock::new();
    static VANG_RE: OnceLock<Regex> = OnceLock::new();
    static XANH_RE: OnceLock<Regex> = OnceLock::new();
    static GACH_RE: OnceLock<Regex> = OnceLock::new();

    match ten {
        "do" => DO_RE.get_or_init(|| Regex::new(r"(?i-u:</do>)").expect("valid </do> regex")),
        "cam" => CAM_RE.get_or_init(|| Regex::new(r"(?i-u:</cam>)").expect("valid </cam> regex")),
        "vang" => {
            VANG_RE.get_or_init(|| Regex::new(r"(?i-u:</vang>)").expect("valid </vang> regex"))
        }
        "xanh" => {
            XANH_RE.get_or_init(|| Regex::new(r"(?i-u:</xanh>)").expect("valid </xanh> regex"))
        }
        "gach" => {
            GACH_RE.get_or_init(|| Regex::new(r"(?i-u:</gach>)").expect("valid </gach> regex"))
        }
        _ => unreachable!("unexpected tag name: {ten}"),
    }
}

/// Wraps each non-blank line in `mo`..`dong`, skipping blank lines to avoid empty spans.
fn rai_tung_dong(noi_dung: &str, mo: &str, dong: &str) -> String {
    let mut out = String::with_capacity(noi_dung.len() + 16);
    for (idx, d) in noi_dung.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if js_trim(d).is_empty() {
            out.push_str(d);
        } else {
            out.push_str(mo);
            out.push_str(js_trim_end(d));
            out.push_str(dong);
        }
    }
    out
}

/// Spreads `**line1\nline2**` into `**line1**\n**line2**`.
fn rai_dam_nhieu_dong(src: &str) -> String {
    if !src.contains("**") {
        return src.to_string();
    }
    let mut ra = String::with_capacity(src.len());
    let mut i = 0usize;
    loop {
        let Some(mo_rel) = src[i..].find("**") else {
            ra.push_str(&src[i..]);
            return ra;
        };
        let mo = i + mo_rel;
        let Some(dong_rel) = src[mo + 2..].find("**") else {
            ra.push_str(&src[i..]);
            return ra;
        };
        let dong = mo + 2 + dong_rel;
        let noi_dung = &src[mo + 2..dong];
        ra.push_str(&src[i..mo]);
        let rai_duoc =
            noi_dung.contains('\n') && !noi_dung.starts_with('*') && !noi_dung.ends_with('*');
        if rai_duoc {
            ra.push_str(&rai_tung_dong(noi_dung, "**", "**"));
        } else {
            ra.push_str("**");
            ra.push_str(noi_dung);
            ra.push_str("**");
        }
        i = dong + 2;
    }
}

/// Spreads `<xanh>line1\nline2</xanh>` into `<xanh>line1</xanh>\n<xanh>line2</xanh>`.
fn rai_the_nhieu_dong(src: &str) -> String {
    if !src.contains('<') {
        return src.to_string();
    }
    let mut ra = String::with_capacity(src.len());
    let mut i = 0usize;
    let open_re = the_mo_re();
    loop {
        let Some(khop) = open_re.find_at(src, i) else {
            ra.push_str(&src[i..]);
            return ra;
        };
        let ten = src[khop.start() + 1..khop.end() - 1].to_ascii_lowercase();
        let dau_nd = khop.end();
        let Some(dong) = the_dong_re(&ten).find_at(src, dau_nd) else {
            ra.push_str(&src[i..dau_nd]);
            i = dau_nd;
            continue;
        };
        let ket_thuc = dong.start();
        let noi_dung = &src[dau_nd..ket_thuc];
        ra.push_str(&src[i..khop.start()]);
        let mo_tag = format!("<{ten}>");
        let dong_tag = format!("</{ten}>");
        if noi_dung.contains('\n') {
            ra.push_str(&rai_tung_dong(noi_dung, &mo_tag, &dong_tag));
        } else {
            ra.push_str(&mo_tag);
            ra.push_str(noi_dung);
            ra.push_str(&dong_tag);
        }
        i = dong.end();
    }
}

/// Spreads multiline bold and color/underline markup into per-line markup (`**` before tags).
pub fn rai_dinh_dang_nhieu_dong(src: &str) -> String {
    let dam = rai_dam_nhieu_dong(src);
    rai_the_nhieu_dong(&dam)
}
