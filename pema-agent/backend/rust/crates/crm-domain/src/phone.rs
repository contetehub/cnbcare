//! Vietnamese phone number normalization (`pema/clinic/domain/phone.py`).

use std::sync::OnceLock;

use regex::Regex;

fn separators_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[\s.\-()]").expect("valid separators regex"))
}

fn number_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:0[35789][0-9]{8}|02[0-9]{9})$").expect("valid phone regex"))
}

/// `"+84 912.345.678"` -> `Some("0912345678")`; `None` when it is not a Vietnamese number.
pub fn normalize_vn_phone(raw: &str) -> Option<String> {
    let stripped = separators_re().replace_all(raw.trim(), "");
    let digits = if let Some(rest) = stripped.strip_prefix("+84") {
        format!("0{rest}")
    } else if stripped.starts_with("84") && (stripped.len() == 11 || stripped.len() == 12) {
        format!("0{}", &stripped[2..])
    } else {
        stripped.into_owned()
    };
    if number_re().is_match(&digits) {
        Some(digits)
    } else {
        None
    }
}
