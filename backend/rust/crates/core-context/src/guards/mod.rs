//! Security guards: linear-time secret redaction and prompt-injection threat scanning.

pub mod secrets;
pub mod threats;

use agent_proto::GuardScannerPort;

pub use secrets::{SecretRedactor, MIN_SECRET_VALUE_CHARS, REDACTED};
pub use threats::{scan_for_threats, ThreatScope, INVISIBLE_CHARS, MAX_SCAN_CHARS};

/// Unified guard scanner implementing `agent_proto::GuardScannerPort`.
#[derive(Clone)]
pub struct GuardScanner {
    redactor: SecretRedactor,
    default_scope: ThreatScope,
}

impl Default for GuardScanner {
    fn default() -> Self {
        Self::new()
    }
}

impl GuardScanner {
    /// Creates a `GuardScanner` with shape-based secret redaction and `ThreatScope::Strict`.
    pub fn new() -> Self {
        Self {
            redactor: SecretRedactor::new(),
            default_scope: ThreatScope::Strict,
        }
    }

    /// Creates a `GuardScanner` that also redacts exact secret values from `env`.
    pub fn from_env<I, K, V>(env: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        Self {
            redactor: SecretRedactor::from_env(env),
            default_scope: ThreatScope::Strict,
        }
    }

    /// Creates a `GuardScanner` initialized from `std::env::vars()`.
    pub fn from_process_env() -> Self {
        Self {
            redactor: SecretRedactor::from_process_env(),
            default_scope: ThreatScope::Strict,
        }
    }

    pub fn with_scope(mut self, scope: ThreatScope) -> Self {
        self.default_scope = scope;
        self
    }

    pub fn with_redactor(mut self, redactor: SecretRedactor) -> Self {
        self.redactor = redactor;
        self
    }

    pub fn scan_threats_in(&self, text: &str, scope: ThreatScope) -> Vec<String> {
        scan_for_threats(text, scope)
    }
}

impl GuardScannerPort for GuardScanner {
    fn scan_threats(&self, text: &str) -> Vec<String> {
        scan_for_threats(text, self.default_scope)
    }

    fn redact_secrets(&self, text: &str) -> String {
        self.redactor.redact(text)
    }
}
