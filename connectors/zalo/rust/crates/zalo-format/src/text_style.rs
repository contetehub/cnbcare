//! One rich-text span as the Zalo channels send it (zca-js `Style`: `start`, `len`, `st`).

/// Offsets are UTF-16 code units of the text the span belongs to.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TextStyle {
    pub start: usize,
    #[serde(rename = "len", alias = "length")]
    pub length: usize,
    #[serde(rename = "st", alias = "style")]
    pub style: String,
}
