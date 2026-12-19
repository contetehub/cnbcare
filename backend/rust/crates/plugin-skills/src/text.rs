//! Words for the plain search over skills: lower case, no diacritics, so "tư vấn" finds "tu van".

/// Returns `true` for a Unicode combining mark (the `Mn` marks NFD splits off a letter).
fn is_combining_mark(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F
    )
}

/// Maps one lower-case precomposed letter to its base letter.
fn base_char(ch: char) -> char {
    match ch {
        'à' | 'á' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ằ' | 'ắ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ầ' | 'ấ' | 'ẩ'
        | 'ẫ' | 'ậ' | 'ä' | 'å' | 'ā' | 'ą' => 'a',
        'đ' | 'ď' => 'd',
        'è' | 'é' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ề' | 'ế' | 'ể' | 'ễ' | 'ệ' | 'ë' | 'ē' | 'ę' | 'ě' => {
            'e'
        }
        'ì' | 'í' | 'ỉ' | 'ĩ' | 'ị' | 'î' | 'ï' | 'ī' | 'į' => 'i',
        'ò' | 'ó' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ồ' | 'ố' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ờ' | 'ớ' | 'ở'
        | 'ỡ' | 'ợ' | 'ö' | 'ø' | 'ō' => 'o',
        'ù' | 'ú' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ừ' | 'ứ' | 'ử' | 'ữ' | 'ự' | 'û' | 'ü' | 'ū' | 'ů' => {
            'u'
        }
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

/// Lower case without diacritics, so "Đừng nhắn" and "dung nhan" fold to the same words.
pub fn fold(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .filter(|ch| !is_combining_mark(*ch))
        .map(base_char)
        .collect()
}

fn word_pattern() -> &'static regex::Regex {
    static PATTERN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    PATTERN.get_or_init(|| regex::Regex::new(r"[a-z0-9]+").expect("valid word pattern"))
}

/// The folded words of `value`.
pub fn words(value: &str) -> Vec<String> {
    word_pattern()
        .find_iter(&fold(value))
        .map(|m| m.as_str().to_string())
        .collect()
}

/// How many of the query's words the item holds, the name and the description counting more.
pub fn relevance(query: &str, item: &crate::models::Item) -> usize {
    use std::collections::HashSet;
    let wanted: HashSet<String> = words(query).into_iter().collect();
    let name: HashSet<String> = words(&item.name).into_iter().collect();
    let description: HashSet<String> = words(&item.description).into_iter().collect();
    let body: HashSet<String> = words(&item.body).into_iter().collect();
    wanted
        .iter()
        .map(|w| {
            3 * usize::from(name.contains(w))
                + 2 * usize::from(description.contains(w))
                + usize::from(body.contains(w))
        })
        .sum()
}
