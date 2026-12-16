//! Normalizes `TextStyle` spans before sending to Zalo (merges overlapping/adjacent
//! same-style spans and sorts deterministically by `(start, -length)`).

use crate::text_style::TextStyle;

/// `zca-js` `TextStyle` wire codes used by the Zalo rich-text pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ZaloTextStyle {
    Bold,
    Italic,
    Underline,
    StrikeThrough,
    Red,
    Orange,
    Yellow,
    Green,
    Small,
    Big,
    UnorderedList,
    OrderedList,
    Indent,
}

impl ZaloTextStyle {
    /// Returns the wire string sent to `zca-js` / Zalo Web.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bold => "b",
            Self::Italic => "i",
            Self::Underline => "u",
            Self::StrikeThrough => "s",
            Self::Red => "c_db342e",
            Self::Orange => "c_f27806",
            Self::Yellow => "c_f7b503",
            Self::Green => "c_15a85f",
            Self::Small => "f_13",
            Self::Big => "f_18",
            Self::UnorderedList => "lst_1",
            Self::OrderedList => "lst_2",
            Self::Indent => "ind_$",
        }
    }
}

/// Builds a `TextStyle` span with a `ZaloTextStyle` code.
#[inline]
pub fn make_style(start: usize, length: usize, style: ZaloTextStyle) -> TextStyle {
    TextStyle {
        start,
        length,
        style: style.as_str().to_string(),
    }
}

/// Merge key for grouping spans of the same visual style.
pub fn khoa_gop(s: &TextStyle) -> String {
    if s.style == ZaloTextStyle::Indent.as_str() {
        format!("{}:1", s.style)
    } else {
        s.style.clone()
    }
}

/// Merges overlapping or adjacent spans of the same style and sorts by `(start ASC, length DESC)`.
pub fn chuan_hoa_styles(styles: Vec<TextStyle>) -> Vec<TextStyle> {
    if styles.len() <= 1 {
        return styles;
    }

    // Preserve first-seen style-key order (matches Python dict insertion order for stable tie-breaks).
    let mut theo_khoa: Vec<(String, Vec<TextStyle>)> = Vec::new();
    for s in styles {
        let key = khoa_gop(&s);
        if let Some((_, group)) = theo_khoa.iter_mut().find(|(k, _)| k == &key) {
            group.push(s);
        } else {
            theo_khoa.push((key, vec![s]));
        }
    }

    let mut ra: Vec<TextStyle> = Vec::new();
    for (_, mut nhom) in theo_khoa {
        nhom.sort_by_key(|s| s.start);
        let mut iter = nhom.into_iter();
        let Some(mut dang_gom) = iter.next() else {
            continue;
        };
        for s in iter {
            let dang_gom_end = dang_gom.start + dang_gom.length;
            if s.start <= dang_gom_end {
                let cuoi = dang_gom_end.max(s.start + s.length);
                dang_gom.length = cuoi - dang_gom.start;
            } else {
                ra.push(dang_gom);
                dang_gom = s;
            }
        }
        ra.push(dang_gom);
    }

    ra.sort_by(|a, b| {
        a.start
            .cmp(&b.start)
            .then_with(|| b.length.cmp(&a.length))
    });
    ra
}
