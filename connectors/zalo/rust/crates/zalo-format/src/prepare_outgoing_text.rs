//! Dispatches sanitization and rich-text formatting according to the `rich_text` setting.

use crate::markdown_to_zalo_styles::{markdown_sang_style_zalo, KetQuaDinhDang};
use crate::sanitize_reply_text::{lam_sach_giu_dinh_dang, lam_sach_tra_loi, KetQuaLamSach};

/// Step 1: guardrails (prompt-leak block, `[SILENT]` removal); keeps or strips markdown
/// depending on `rich_text`.
pub fn lam_sach_theo_cau_hinh(text: &str, rich_text: bool) -> KetQuaLamSach {
    if rich_text {
        lam_sach_giu_dinh_dang(text)
    } else {
        lam_sach_tra_loi(text)
    }
}

/// Step 2: converts markdown into Zalo `TextStyle` spans when `rich_text` is enabled;
/// otherwise returns the text unchanged with empty styles.
pub fn dinh_dang_neu_bat(text: &str, rich_text: bool) -> KetQuaDinhDang {
    if !rich_text {
        return KetQuaDinhDang {
            text: text.to_string(),
            styles: Vec::new(),
        };
    }
    markdown_sang_style_zalo(text)
}
