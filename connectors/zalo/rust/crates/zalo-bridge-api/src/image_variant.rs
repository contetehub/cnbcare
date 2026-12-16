//! Image variant selection and lightweight PNG/JPEG dimension & token estimation.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

const PREF_THUMB: &[&str] = &["thumb", "normalUrl", "href", "oriUrl", "hd"];
const PREF_NORMAL: &[&str] = &["normalUrl", "href", "oriUrl", "hd", "thumb"];
const PREF_HD: &[&str] = &["hd", "oriUrl", "href", "normalUrl", "thumb"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickedImage {
    pub url: String,
    pub variant: String,
}

fn preference(quality: &str) -> &'static [&'static str] {
    match quality {
        "thumb" => PREF_THUMB,
        "hd" => PREF_HD,
        _ => PREF_NORMAL,
    }
}

/// Select the best available image URL from a Zalo message `content` object
/// according to `quality` (`"thumb"` | `"normal"` | `"hd"`).
pub fn pick_image_variant(content: &Map<String, Value>, quality: &str) -> Option<PickedImage> {
    for &key in preference(quality) {
        if let Some(raw) = content.get(key).and_then(Value::as_str) {
            let trimmed = raw.trim();
            if trimmed.starts_with("http") {
                return Some(PickedImage {
                    url: trimmed.to_string(),
                    variant: key.to_string(),
                });
            }
        }
    }
    None
}

/// Estimate image token usage via `(width * height) / 750`, rounded half-up.
pub fn estimate_image_tokens(width: u32, height: u32) -> u64 {
    if width == 0 || height == 0 {
        return 0;
    }
    let pixels = (width as f64) * (height as f64);
    (pixels / 750.0 + 0.5).floor() as u64
}

/// Inspect raw PNG or JPEG header bytes to extract `(width, height)` without decoding.
pub fn read_image_size(data: &[u8]) -> Option<(u32, u32)> {
    // PNG: 8-byte signature, IHDR width/height are 32-bit big-endian at offsets 16..24.
    if data.len() > 24 && u32::from_be_bytes([data[0], data[1], data[2], data[3]]) == 0x8950_4E47 {
        let width = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
        let height = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
        return Some((width, height));
    }

    // JPEG: scan until SOF marker (0xC0..=0xCF excluding DHT/JPG/DAC).
    if data.len() > 4 && data[0] == 0xFF && data[1] == 0xD8 {
        let mut offset = 2usize;
        while offset + 9 < data.len() {
            if data[offset] != 0xFF {
                offset += 1;
                continue;
            }
            let marker = data[offset + 1];
            if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
                let height = u16::from_be_bytes([data[offset + 5], data[offset + 6]]) as u32;
                let width = u16::from_be_bytes([data[offset + 7], data[offset + 8]]) as u32;
                return Some((width, height));
            }
            let segment_length = u16::from_be_bytes([data[offset + 2], data[offset + 3]]) as usize;
            if segment_length < 2 {
                return None;
            }
            offset += 2 + segment_length;
        }
    }

    None
}
