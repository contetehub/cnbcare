//! Zalo outgoing text sanitization and rich-text style formatting (`zca-js` UTF-16 offsets).

pub mod js_whitespace;
pub mod markdown_inline_styles;
pub mod markdown_to_zalo_styles;
pub mod multiline_markup_per_line;
pub mod normalize_zalo_styles;
pub mod prepare_outgoing_text;
pub mod prompt_leak_markers;
pub mod sanitize_code_block;
pub mod sanitize_reply_text;
pub mod silent_sentinel;
pub mod text_style;
pub mod utf16_text;

pub use js_whitespace::{
    is_js_line_terminator, is_js_whitespace, js_trim, js_trim_end, js_trim_start, JS_NOT_S, JS_S,
    JS_WS_CHARS,
};
pub use markdown_to_zalo_styles::{
    la_cau_dan, la_dong_danh_sach, la_dong_khoi, markdown_sang_style_zalo, KetQuaDinhDang,
};
pub use multiline_markup_per_line::rai_dinh_dang_nhieu_dong;
pub use normalize_zalo_styles::{chuan_hoa_styles, khoa_gop, make_style, ZaloTextStyle};
pub use prepare_outgoing_text::{dinh_dang_neu_bat, lam_sach_theo_cau_hinh};
pub use prompt_leak_markers::DAU_HIEU_RO_PROMPT;
pub use sanitize_reply_text::{
    co_dau_hieu_ro_prompt, lam_sach_giu_dinh_dang, lam_sach_tra_loi, KetQuaLamSach,
};
pub use silent_sentinel::{is_silent_response, la_dong_sentinel, SILENT_TOKEN};
pub use text_style::TextStyle;
pub use utf16_text::{
    byte_index_to_utf16, from_units, khong_cat_giua_cap_thay_the, to_units, utf16_len,
    utf16_slice, utf16_to_byte_index,
};
