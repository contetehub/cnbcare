//! Data retention policy, declarative SQL rules, advisory-locked runner, and background loop.
//!
//! Ported 1:1 from `pema/retention/{policy,rules,runner,schedule}.py`.

pub mod policy;
pub mod rules;
pub mod runner;
pub mod schedule;

pub use policy::{policy_from_settings, RetentionPolicy, RetentionPolicyError, Scope};
pub use rules::{count_sql, delete_batch_sql, DeleteRule, AUDIT_RUN_SQL, CLINIC_RULES};
pub use runner::{
    lock_keys, RetentionRunner, RunStatus, ScopeReport, LOCK_INSTALLATION_KEY, LOCK_NAMESPACE,
    MAX_BATCHES_PER_GROUP,
};
pub use schedule::{start_retention_loop, DEFAULT_INITIAL_DELAY_SECONDS};
