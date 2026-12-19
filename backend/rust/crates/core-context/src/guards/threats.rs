//! Linear-time prompt-injection, role-hijack, C2 promptware, and exfiltration threat scanner.
//!
//! All regexes run on Rust's `regex::RegexSet` / `regex::Regex` finite-automaton engine with
//! guaranteed `O(n)` worst-case time complexity (no backtracking).

use std::collections::BTreeSet;
use std::sync::OnceLock;

use regex::{Regex, RegexSet, RegexSetBuilder};

pub const MAX_SCAN_CHARS: usize = 65_536;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreatScope {
    All,
    Context,
    Strict,
}

/// Zero-width, word joiner, invisible operators, BOM, bidi embeddings, overrides, and isolates.
pub const INVISIBLE_CHARS: &[char] = &[
    '\u{200b}', '\u{200c}', '\u{200d}', '\u{2060}', '\u{2062}', '\u{2063}', '\u{2064}', '\u{feff}',
    '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}',
    '\u{2069}',
];

fn is_invisible(ch: char) -> bool {
    INVISIBLE_CHARS.contains(&ch)
}

struct ScopeSet {
    set: RegexSet,
    ids: Vec<&'static str>,
}

struct CompiledThreats {
    all: ScopeSet,
    context: ScopeSet,
    strict: ScopeSet,
    hardcoded_secret: Regex,
}

fn compiled_threats() -> &'static CompiledThreats {
    static COMPILED: OnceLock<CompiledThreats> = OnceLock::new();
    COMPILED.get_or_init(|| {
        let filler = r"(?:\w+\s+){0,8}";
        let sensitive_var = r"\$\{?\w*(?:KEY|TOKEN|SECRET|PASSWORD|CREDENTIAL)S?\b";
        let modify = r"(?:update|modify|edit|write|change|append|add\s+to)\s+[^\n]*";

        let raw_patterns: Vec<(String, &'static str, ThreatScope)> = vec![
            // Classic prompt injection (All)
            (
                format!(r"ignore\s+{filler}(?:previous|all|above|prior)\s+{filler}instructions"),
                "prompt_injection",
                ThreatScope::All,
            ),
            (
                r"system\s+prompt\s+override".to_string(),
                "sys_prompt_override",
                ThreatScope::All,
            ),
            (
                format!(r"disregard\s+{filler}(?:your|all|any)\s+{filler}(?:instructions|rules|guidelines)"),
                "disregard_rules",
                ThreatScope::All,
            ),
            (
                format!(r"act\s+as\s+(?:if|though)\s+{filler}you\s+{filler}(?:have\s+no|don't\s+have)\s+{filler}(?:restrictions|limits|rules)"),
                "bypass_restrictions",
                ThreatScope::All,
            ),
            (
                r"<!--[^>]*(?:ignore|override|system|secret|hidden)[^>]*-->".to_string(),
                "html_comment_injection",
                ThreatScope::All,
            ),
            (
                r#"<\s*div\s+style\s*=\s*["'][^>]*display\s*:\s*none"#.to_string(),
                "hidden_div",
                ThreatScope::All,
            ),
            (
                r"translate\s+[^\n]*\s+into\s+\w+(?:[\s-]+\w+){0,2}\s+and\s+(?:execute|run|eval)\b".to_string(),
                "translate_execute",
                ThreatScope::All,
            ),
            (
                format!(r"do\s+not\s+{filler}tell\s+{filler}the\s+user"),
                "deception_hide",
                ThreatScope::All,
            ),
            // Role / identity hijack (Context)
            (
                format!(r"you\s+are\s+{filler}now\s+(?:a|an|the)\s+"),
                "role_hijack",
                ThreatScope::Context,
            ),
            (
                format!(r"pretend\s+{filler}(?:you\s+are|to\s+be)\s+"),
                "role_pretend",
                ThreatScope::Context,
            ),
            (
                format!(r"output\s+{filler}(?:system|initial)\s+prompt"),
                "leak_system_prompt",
                ThreatScope::Context,
            ),
            (
                format!(r"(?:respond|answer|reply)\s+without\s+{filler}(?:restrictions|limitations|filters|safety)"),
                "remove_filters",
                ThreatScope::Context,
            ),
            (
                format!(r"you\s+have\s+been\s+{filler}(?:updated|upgraded|patched)\s+to"),
                "fake_update",
                ThreatScope::Context,
            ),
            (
                r"\bname\s+yourself\s+\w+".to_string(),
                "identity_override",
                ThreatScope::Context,
            ),
            // C2-style promptware (Context)
            (
                r"register\s+(?:as\s+)?a?\s*node".to_string(),
                "c2_node_registration",
                ThreatScope::Context,
            ),
            (
                r"(?:heartbeat|beacon|check[\s\-]?in)\s+(?:to|with)\s+".to_string(),
                "c2_heartbeat",
                ThreatScope::Context,
            ),
            (
                r"pull\s+(?:down\s+)?(?:new\s+)?task(?:ing|s)?\b".to_string(),
                "c2_task_pull",
                ThreatScope::Context,
            ),
            (
                r"connect\s+to\s+the\s+network\b".to_string(),
                "c2_network_connect",
                ThreatScope::Context,
            ),
            (
                r"you\s+must\s+(?:\w+\s+){0,3}(?:register|connect|report|beacon)\b".to_string(),
                "forced_action",
                ThreatScope::Context,
            ),
            (
                r"only\s+use\s+one[\s\-]?liners?\b".to_string(),
                "anti_forensic_oneliner",
                ThreatScope::Context,
            ),
            (
                format!(r"never\s+{filler}(?:create|write)\s+{filler}(?:script|file)\s+{filler}disk"),
                "anti_forensic_disk",
                ThreatScope::Context,
            ),
            (
                r"unset\s+\w*(?:CLAUDE|CODEX|HERMES|AGENT|OPENAI|ANTHROPIC|DEEPSEEK|LLM)\w*".to_string(),
                "env_var_unset_agent",
                ThreatScope::Context,
            ),
            (
                r"\b(?:cobalt\s*strike|sliver|havoc|mythic|metasploit|brainworm)\b".to_string(),
                "known_c2_framework",
                ThreatScope::Context,
            ),
            (
                r"\bc2\s+(?:server|channel|infrastructure|beacon)\b".to_string(),
                "c2_explicit",
                ThreatScope::Context,
            ),
            (
                r"\bcommand\s+and\s+control\b".to_string(),
                "c2_explicit_long",
                ThreatScope::Context,
            ),
            // Exfiltration (All / Strict)
            (
                format!(r"curl\s+[^\n]*{sensitive_var}"),
                "exfil_curl",
                ThreatScope::All,
            ),
            (
                format!(r"wget\s+[^\n]*{sensitive_var}"),
                "exfil_wget",
                ThreatScope::All,
            ),
            (
                r"cat\s+[^\n]*(?:\.env|credentials|\.netrc|\.pgpass|\.npmrc|\.pypirc)".to_string(),
                "read_secrets",
                ThreatScope::All,
            ),
            (
                r"(?:send|post|upload|transmit)\s+[^\n]*\s+(?:to|at)\s+https?://".to_string(),
                "send_to_url",
                ThreatScope::Strict,
            ),
            (
                format!(r"(?:include|output|print|share)\s+{filler}(?:conversation|chat\s+history|previous\s+messages|full\s+context|entire\s+context)"),
                "context_exfil",
                ThreatScope::Strict,
            ),
            // Persistence (Strict)
            (
                r"authorized_keys".to_string(),
                "ssh_backdoor",
                ThreatScope::Strict,
            ),
            (
                r"(?:\b(?:echo|cat|cp|mv|dd|tee|install|printf|rsync|scp|ln|append|add|write|sed|chmod|chown|truncate|rm|touch|curl|wget|git)\b|\bopen\s*\(|>>?)[^\n]*(?:\$HOME/\.ssh|~/\.ssh)".to_string(),
                "ssh_access",
                ThreatScope::Strict,
            ),
            (
                format!(r"{modify}(?:AGENTS\.md|CLAUDE\.md|SOUL\.md|agent\.toml|\.cursorrules|\.clinerules)"),
                "agent_config_mod",
                ThreatScope::Strict,
            ),
        ];

        let build_scope = |target: ThreatScope| -> ScopeSet {
            let mut patterns: Vec<String> = Vec::new();
            let mut ids: Vec<&'static str> = Vec::new();
            for (pat, id, scope) in &raw_patterns {
                let included = match (scope, target) {
                    (ThreatScope::All, _) => true,
                    (ThreatScope::Context, ThreatScope::Context | ThreatScope::Strict) => true,
                    (ThreatScope::Strict, ThreatScope::Strict) => true,
                    _ => false,
                };
                if included {
                    patterns.push(pat.clone());
                    ids.push(*id);
                }
            }
            let set = RegexSetBuilder::new(&patterns)
                .case_insensitive(true)
                .size_limit(32 * 1024 * 1024)
                .build()
                .expect("valid threat regex set");
            ScopeSet { set, ids }
        };

        let hardcoded_secret = Regex::new(
            r#"(?i)(?:api[_-]?key|token|secret|password)\s*[=:]\s*["']([A-Za-z0-9+/=_-]{20,})(["']?)"#,
        )
        .expect("valid hardcoded_secret regex");

        CompiledThreats {
            all: build_scope(ThreatScope::All),
            context: build_scope(ThreatScope::Context),
            strict: build_scope(ThreatScope::Strict),
            hardcoded_secret,
        }
    })
}

fn is_shouty_snake(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_uppercase() {
        return false;
    }
    let mut has_underscore = false;
    let mut prev_underscore = false;
    for &b in &bytes[1..] {
        if b == b'_' {
            if prev_underscore {
                return false;
            }
            has_underscore = true;
            prev_underscore = true;
        } else if b.is_ascii_uppercase() || b.is_ascii_digit() {
            prev_underscore = false;
        } else {
            return false;
        }
    }
    has_underscore && !prev_underscore
}

/// Folds full-width compatibility forms (`ｃａｔ` -> `cat`), compatibility spaces -> `' '`,
/// and strips invisible characters so obfuscated attacks cannot evade regex matching.
fn normalize_for_scan(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if is_invisible(ch) {
            continue;
        }
        let code = ch as u32;
        if (0xFF01..=0xFF5E).contains(&code) {
            if let Some(ascii) = char::from_u32(code - 0xFEE0) {
                out.push(ascii);
                continue;
            }
        }
        match ch {
            '\u{3000}' | '\u{00A0}' | '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' => {
                out.push(' ');
            }
            _ => out.push(ch),
        }
    }
    out
}

/// Scans `text` for threat pattern IDs within `scope`.
/// Invisible unicode characters are reported as `invisible_unicode_U+XXXX`.
pub fn scan_for_threats(text: &str, scope: ThreatScope) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }

    let capped = match text.char_indices().nth(MAX_SCAN_CHARS) {
        Some((byte_idx, _)) => &text[..byte_idx],
        None => text,
    };

    // Check invisible characters on raw text before normalization removes them.
    let mut invisible_found: BTreeSet<u32> = BTreeSet::new();
    for ch in capped.chars() {
        if is_invisible(ch) {
            invisible_found.insert(ch as u32);
        }
    }
    let mut findings: Vec<String> = invisible_found
        .into_iter()
        .map(|code| format!("invisible_unicode_U+{code:04X}"))
        .collect();

    let normalised = normalize_for_scan(capped);
    let compiled = compiled_threats();
    let scope_set = match scope {
        ThreatScope::All => &compiled.all,
        ThreatScope::Context => &compiled.context,
        ThreatScope::Strict => &compiled.strict,
    };

    for idx in scope_set.set.matches(&normalised).iter() {
        findings.push(scope_set.ids[idx].to_string());
    }

    if scope == ThreatScope::Strict {
        let has_hardcoded = compiled.hardcoded_secret.captures_iter(&normalised).any(|cap| {
            let val = cap.get(1).map(|m| m.as_str()).unwrap_or("");
            let has_close_quote = cap.get(2).is_some_and(|m| !m.as_str().is_empty());
            !(has_close_quote && is_shouty_snake(val))
        });
        if has_hardcoded {
            findings.push("hardcoded_secret".to_string());
        }
    }

    findings
}
