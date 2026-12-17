//! Vietnamese text diacritic stripping and Vietnamese phone number normalization.
//!
//! Ported 1:1 from:
//! - `apps/api/pema/shared/bo_dau_tieng_viet.py`
//! - `apps/api/pema/clinic/domain/phone.py`

/// Strip Vietnamese diacritics (and common Latin diacritics) plus `đ`/`Đ` -> `d`/`D`.
///
/// Handles both NFC (precomposed Vietnamese/Latin code points) and NFD (base letter + combining
/// marks in `U+0300..=U+036F`), producing identical output to Python's
/// `re.sub(r"[\u0300-\u036f]", "", unicodedata.normalize("NFD", s)).replace("đ", "d").replace("Đ", "D")`.
pub fn bo_dau_tieng_viet(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        // Drop Unicode combining diacritical marks (U+0300..=U+036F).
        if ('\u{0300}'..='\u{036F}').contains(&ch) {
            continue;
        }
        out.push(strip_diacritic_char(ch));
    }
    out
}

fn strip_diacritic_char(ch: char) -> char {
    match ch {
        // Explicit Vietnamese đ / Đ
        'đ' | 'ď' => 'd',
        'Đ' | 'Ď' => 'D',

        // Lowercase a
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' | 'ǎ' | 'ǟ' | 'ǡ' | 'ǻ' | 'ȁ'
        | 'ȃ' | 'ȧ' | 'ạ' | 'ả' | 'ấ' | 'ầ' | 'ẩ' | 'ẫ' | 'ậ' | 'ắ' | 'ằ' | 'ẳ' | 'ẵ' | 'ặ' => {
            'a'
        }
        // Uppercase A
        'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'Ā' | 'Ă' | 'Ą' | 'Ǎ' | 'Ǟ' | 'Ǡ' | 'Ǻ' | 'Ȁ'
        | 'Ȃ' | 'Ȧ' | 'Ạ' | 'Ả' | 'Ấ' | 'Ầ' | 'Ẩ' | 'Ẫ' | 'Ậ' | 'Ắ' | 'Ằ' | 'Ẳ' | 'Ẵ' | 'Ặ' => {
            'A'
        }

        // Lowercase e
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' | 'ȅ' | 'ȇ' | 'ȩ' | 'ẹ' | 'ẻ'
        | 'ẽ' | 'ế' | 'ề' | 'ể' | 'ễ' | 'ệ' => 'e',
        // Uppercase E
        'È' | 'É' | 'Ê' | 'Ë' | 'Ē' | 'Ĕ' | 'Ė' | 'Ę' | 'Ě' | 'Ȅ' | 'Ȇ' | 'Ȩ' | 'Ẹ' | 'Ẻ'
        | 'Ẽ' | 'Ế' | 'Ề' | 'Ể' | 'Ễ' | 'Ệ' => 'E',

        // Lowercase i
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ǐ' | 'ȉ' | 'ȋ' | 'ỉ' | 'ị' => 'i',
        // Uppercase I
        'Ì' | 'Í' | 'Î' | 'Ï' | 'Ĩ' | 'Ī' | 'Ĭ' | 'Į' | 'İ' | 'Ǐ' | 'Ȉ' | 'Ȋ' | 'Ỉ' | 'Ị' => 'I',

        // Lowercase o
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ō' | 'ŏ' | 'ő' | 'ơ' | 'ǒ' | 'ǫ' | 'ǭ' | 'ȍ' | 'ȏ'
        | 'ȫ' | 'ȭ' | 'ȯ' | 'ȱ' | 'ọ' | 'ỏ' | 'ố' | 'ồ' | 'ổ' | 'ỗ' | 'ộ' | 'ớ' | 'ờ' | 'ở'
        | 'ỡ' | 'ợ' => 'o',
        // Uppercase O
        'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ō' | 'Ŏ' | 'Ő' | 'Ơ' | 'Ǒ' | 'Ǫ' | 'Ǭ' | 'Ȍ' | 'Ȏ'
        | 'Ȫ' | 'Ȭ' | 'Ȯ' | 'Ȱ' | 'Ọ' | 'Ỏ' | 'Ố' | 'Ồ' | 'Ổ' | 'Ỗ' | 'Ộ' | 'Ớ' | 'Ờ' | 'Ở'
        | 'Ỡ' | 'Ợ' => 'O',

        // Lowercase u
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ư' | 'ǔ' | 'ǖ' | 'ǘ'
        | 'ǚ' | 'ǜ' | 'ȕ' | 'ȗ' | 'ụ' | 'ủ' | 'ứ' | 'ừ' | 'ử' | 'ữ' | 'ự' => 'u',
        // Uppercase U
        'Ù' | 'Ú' | 'Û' | 'Ü' | 'Ũ' | 'Ū' | 'Ŭ' | 'Ů' | 'Ű' | 'Ų' | 'Ư' | 'Ǔ' | 'Ǖ' | 'Ǘ'
        | 'Ǚ' | 'Ǜ' | 'Ȕ' | 'Ȗ' | 'Ụ' | 'Ủ' | 'Ứ' | 'Ừ' | 'Ử' | 'Ữ' | 'Ự' => 'U',

        // Lowercase y
        'ý' | 'ÿ' | 'ŷ' | 'ȳ' | 'ỳ' | 'ỵ' | 'ỷ' | 'ỹ' => 'y',
        // Uppercase Y
        'Ý' | 'Ÿ' | 'Ŷ' | 'Ȳ' | 'Ỳ' | 'Ỵ' | 'Ỷ' | 'Ỹ' => 'Y',

        // Common Latin consonants with combining diacritics
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'Ç' | 'Ć' | 'Ĉ' | 'Ċ' | 'Č' => 'C',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' | 'ǧ' | 'ǵ' => 'g',
        'Ĝ' | 'Ğ' | 'Ġ' | 'Ģ' | 'Ǧ' | 'Ǵ' => 'G',
        'ĥ' => 'h',
        'Ĥ' => 'H',
        'ĵ' => 'j',
        'Ĵ' => 'J',
        'ķ' | 'ǩ' => 'k',
        'Ķ' | 'Ǩ' => 'K',
        'ĺ' | 'ļ' | 'ľ' => 'l',
        'Ĺ' | 'Ļ' | 'Ľ' => 'L',
        'ñ' | 'ń' | 'ņ' | 'ň' | 'ǹ' => 'n',
        'Ñ' | 'Ń' | 'Ņ' | 'Ň' | 'Ǹ' => 'N',
        'ŕ' | 'ŗ' | 'ř' | 'ȑ' | 'ȓ' => 'r',
        'Ŕ' | 'Ŗ' | 'Ř' | 'Ȑ' | 'Ȓ' => 'R',
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => 's',
        'Ś' | 'Ŝ' | 'Ş' | 'Š' | 'Ș' => 'S',
        'ţ' | 'ť' | 'ț' => 't',
        'Ţ' | 'Ť' | 'Ț' => 'T',
        'ŵ' => 'w',
        'Ŵ' => 'W',
        'ź' | 'ż' | 'ž' => 'z',
        'Ź' | 'Ż' | 'Ž' => 'Z',

        other => other,
    }
}

/// Normalize a Vietnamese phone number to digits-only starting with `0`.
///
/// Examples:
/// - `"+84 912.345.678"` -> `Some("0912345678")`
/// - `"842812345678"` -> `Some("02812345678")`
/// - invalid numbers -> `None`
///
/// Mobiles have 10 digits (`03`, `05`, `07`, `08`, `09`), landlines have 11 digits (`02` + area code).
pub fn normalize_vn_phone(raw: &str) -> Option<String> {
    let mut digits: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '.' | '-' | '(' | ')'))
        .collect();

    if let Some(rest) = digits.strip_prefix("+84") {
        digits = format!("0{rest}");
    } else if let Some(rest) = digits.strip_prefix("84") {
        if digits.len() == 11 || digits.len() == 12 {
            digits = format!("0{rest}");
        }
    }

    let bytes = digits.as_bytes();
    if !bytes.iter().all(|b| b.is_ascii_digit()) {
        return None;
    }

    let is_mobile =
        bytes.len() == 10 && bytes[0] == b'0' && matches!(bytes[1], b'3' | b'5' | b'7' | b'8' | b'9');
    let is_landline = bytes.len() == 11 && bytes[0] == b'0' && bytes[1] == b'2';

    if is_mobile || is_landline {
        Some(digits)
    } else {
        None
    }
}
