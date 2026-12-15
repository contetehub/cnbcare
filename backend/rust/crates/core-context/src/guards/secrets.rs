//! Linear-time secret redaction using `aho-corasick` (exact env values) and `regex` (credential shapes).

use std::collections::HashSet;
use std::sync::OnceLock;

use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};
use regex::Regex;

pub const REDACTED: &str = "[redacted]";
pub const MIN_SECRET_VALUE_CHARS: usize = 8;

struct ShapePatterns {
    secret_env_name: Regex,
    shapes: Vec<Regex>,
    bearer: Regex,
}

fn shape_patterns() -> &'static ShapePatterns {
    static PATTERNS: OnceLock<ShapePatterns> = OnceLock::new();
    PATTERNS.get_or_init(|| ShapePatterns {
        secret_env_name: Regex::new(r"(?i)(KEY|TOKEN|SECRET|PASSWORD)S?$").expect("valid regex"),
        shapes: vec![
            Regex::new(r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----")
                .expect("valid regex"),
            Regex::new(r"\bsk-ant-[A-Za-z0-9_-]{16,}").expect("valid regex"),
            Regex::new(r"\bsk-[A-Za-z0-9_-]{16,}").expect("valid regex"),
            Regex::new(r"\bpak_[A-Za-z0-9_-]{16,}").expect("valid regex"),
            Regex::new(r"\bAKIA[0-9A-Z]{16}\b").expect("valid regex"),
            Regex::new(r"\bgh[pousr]_[A-Za-z0-9]{30,}").expect("valid regex"),
            Regex::new(r"\bxox[abpr]-[A-Za-z0-9-]{10,}").expect("valid regex"),
            Regex::new(r"\bAIza[0-9A-Za-z_-]{35}\b").expect("valid regex"),
        ],
        bearer: Regex::new(r"(?i)(\bbearer\s+)[A-Za-z0-9._~+/=-]{16,}").expect("valid regex"),
    })
}

/// Masks known credential shapes (`sk-...`, `sk-ant-...`, `pak_...`, `AKIA...`, `ghp_...`,
/// `xox...`, `AIza...`, PEM private keys, `Bearer ...`) and exact values of secret-looking
/// environment variables in linear `O(n)` time.
#[derive(Clone, Default)]
pub struct SecretRedactor {
    exact_matcher: Option<AhoCorasick>,
    replacement_count: usize,
}

impl SecretRedactor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a redactor that also masks exact values from env entries whose key ends with
    /// `KEY`, `TOKEN`, `SECRET`, or `PASSWORD` (optionally plural, case-insensitive) and whose
    /// value has at least `MIN_SECRET_VALUE_CHARS` characters.
    pub fn from_env<I, K, V>(env: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let patterns = shape_patterns();
        let mut unique: HashSet<String> = HashSet::new();
        for (k, v) in env {
            let val = v.as_ref();
            if patterns.secret_env_name.is_match(k.as_ref())
                && val.chars().count() >= MIN_SECRET_VALUE_CHARS
            {
                unique.insert(val.to_string());
            }
        }
        Self::from_secret_values(unique)
    }

    /// Builds a redactor initialized from `std::env::vars()`.
    pub fn from_process_env() -> Self {
        Self::from_env(std::env::vars())
    }

    /// Builds a redactor masking an explicit list of literal secret values in addition to shapes.
    pub fn from_secret_values<I, S>(values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut unique: Vec<String> = values
            .into_iter()
            .map(Into::into)
            .filter(|v| v.chars().count() >= MIN_SECRET_VALUE_CHARS)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();

        if unique.is_empty() {
            return Self::default();
        }
        unique.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));

        let matcher = AhoCorasickBuilder::new()
            .match_kind(MatchKind::LeftmostLongest)
            .build(&unique)
            .ok();
        let replacement_count = unique.len();

        Self {
            exact_matcher: matcher,
            replacement_count,
        }
    }

    pub fn redact(&self, text: &str) -> String {
        if text.is_empty() {
            return String::new();
        }
        let mut out = if let Some(ref ac) = self.exact_matcher {
            let replacements = vec![REDACTED; self.replacement_count];
            ac.replace_all(text, &replacements)
        } else {
            text.to_string()
        };

        let patterns = shape_patterns();
        for shape in &patterns.shapes {
            if shape.is_match(&out) {
                out = shape.replace_all(&out, REDACTED).into_owned();
            }
        }
        if patterns.bearer.is_match(&out) {
            out = patterns
                .bearer
                .replace_all(&out, format!("${{1}}{REDACTED}"))
                .into_owned();
        }
        out
    }
}
