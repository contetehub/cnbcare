//! Declarative SQL predicates for what the retention job deletes.
//!
//! Ported 1:1 from `pema/retention/rules.py`.
//! `clinic.audit_log`, clinical records (`patient`, `appointment`, `consent`, `treatment_*`,
//! `episode`, `crm_*`), and `clinic.patient_channel` / `clinic.agent_event` (L4) are NEVER
//! purged by retention.

use crate::retention::policy::{RetentionPolicy, Scope};

/// One data group deleted when older than its cutoff (`now - days`).
#[derive(Debug, Clone, Copy)]
pub struct DeleteRule {
    /// Snake_case key reported in [`crate::retention::runner::ScopeReport`] and audit counters.
    pub group: &'static str,
    pub scope: Scope,
    pub days: fn(&RetentionPolicy) -> u32,
    pub table: &'static str,
    /// Predicate on table alias `t`; bound parameters are `$1` (`clinic_id`) and `$2` (`cutoff`).
    pub where_clause: &'static str,
    /// Optional stricter predicate for real deletes (`$1` = `clinic_id`, `$2` = `cutoff`).
    pub delete_where: Option<&'static str>,
}

fn auth_session_days(policy: &RetentionPolicy) -> u32 {
    policy.auth_session_days
}

/// Clinic-scope retention rules (executed as role `be_app`).
pub const CLINIC_RULES: &[DeleteRule] = &[DeleteRule {
    group: "auth_sessions",
    scope: Scope::Clinic,
    days: auth_session_days,
    table: "clinic.auth_session",
    where_clause: "t.expires_at < $2",
    delete_where: None,
}];

/// Audit summary function called once per real run (counters only, no PII).
pub const AUDIT_RUN_SQL: &str = "SELECT clinic.record_retention_run($1, $2)";

/// Replace standalone alias `t.` with `x.` (only when not preceded by `[A-Za-z0-9_]`).
fn replace_alias_t(sql: &str) -> String {
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b't' && i + 1 < bytes.len() && bytes[i + 1] == b'.' {
            let preceded_by_ident = i > 0 && {
                let prev = bytes[i - 1];
                prev.is_ascii_alphanumeric() || prev == b'_'
            };
            if !preceded_by_ident {
                out.push_str("x.");
                i += 2;
                continue;
            }
        }
        let ch = sql[i..].chars().next().expect("valid utf-8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Build the dry-run count SQL (`$1 = clinic_id`, `$2 = cutoff`).
pub fn count_sql(rule: &DeleteRule) -> String {
    format!(
        "SELECT count(*) FROM {} t WHERE t.clinic_id = $1 AND ({})",
        rule.table, rule.where_clause
    )
}

/// Build the batched `FOR UPDATE SKIP LOCKED` delete SQL (`$1 = clinic_id`, `$2 = cutoff`, `$3 = batch`).
pub fn delete_batch_sql(rule: &DeleteRule) -> String {
    let raw_where = rule.delete_where.unwrap_or(rule.where_clause);
    let where_x = replace_alias_t(raw_where);
    format!(
        "DELETE FROM {} t WHERE t.clinic_id = $1 \
         AND t.ctid = ANY (ARRAY(\
             SELECT x.ctid FROM {} x WHERE x.clinic_id = $1 AND ({}) \
             LIMIT $3 FOR UPDATE OF x SKIP LOCKED\
         ))",
        rule.table, rule.table, where_x
    )
}
