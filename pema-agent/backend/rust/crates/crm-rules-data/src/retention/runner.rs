//! Batched, advisory-locked retention runner for the installation's clinic.
//!
//! Ported 1:1 from `pema/retention/runner.py`.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::audit::read_installation_clinic_id;
use crate::retention::policy::{RetentionPolicy, Scope};
use crate::retention::rules::{count_sql, delete_batch_sql, DeleteRule, AUDIT_RUN_SQL, CLINIC_RULES};

/// Maximum batches per group per run; hitting this marks the group as `capped`.
pub const MAX_BATCHES_PER_GROUP: usize = 1000;

/// First advisory lock key (`"PEMA"` = `0x50454D41`); scope index is added to it.
pub const LOCK_NAMESPACE: i32 = 0x5045_4D41;

/// Second advisory lock key: fixed `0` (single clinic per installation).
pub const LOCK_INSTALLATION_KEY: i32 = 0;

/// Outcome status of a single scope retention pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Done,
    SkippedLocked,
}

impl RunStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::SkippedLocked => "skipped_locked",
        }
    }
}

impl fmt::Display for RunStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Statistics for one retention scope pass (deleted counts, or would-delete counts in dry run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeReport {
    pub clinic_id: Uuid,
    pub scope: Scope,
    pub dry_run: bool,
    pub status: RunStatus,
    pub counts: BTreeMap<String, i64>,
    pub capped: Vec<String>,
    pub disabled: Vec<String>,
    pub failed: Vec<String>,
}

impl ScopeReport {
    pub fn new(clinic_id: Uuid, scope: Scope, dry_run: bool) -> Self {
        Self {
            clinic_id,
            scope,
            dry_run,
            status: RunStatus::Done,
            counts: BTreeMap::new(),
            capped: Vec::new(),
            disabled: Vec::new(),
            failed: Vec::new(),
        }
    }

    pub fn add(&mut self, group: &str, n: i64) {
        *self.counts.entry(group.to_string()).or_insert(0) += n;
    }

    /// Human-readable CLI summary matching `pema/retention/cli.py::format_report`.
    pub fn format_report(&self) -> String {
        let verb = if self.dry_run {
            "would delete"
        } else {
            "deleted"
        };
        let mut lines = vec![format!(
            "scope={} status={}",
            self.scope.as_str(),
            self.status.as_str()
        )];
        if self.status == RunStatus::SkippedLocked {
            lines.push("  skipped: another runner holds the lock for this scope".to_string());
            return lines.join("\n");
        }
        for (group, count) in &self.counts {
            lines.push(format!("  {verb} {group}: {count}"));
        }
        if !self.disabled.is_empty() {
            lines.push(format!("  kept (0 days): {}", self.disabled.join(", ")));
        }
        if !self.capped.is_empty() {
            lines.push(format!(
                "  more left (batch cap reached, the next run continues): {}",
                self.capped.join(", ")
            ));
        }
        if !self.failed.is_empty() {
            lines.push(format!("  FAILED: {}", self.failed.join(", ")));
        }
        lines.join("\n")
    }
}

/// The two `int4` keys for `pg_try_advisory_lock` for `scope`.
pub fn lock_keys(scope: Scope) -> (i32, i32) {
    let idx = Scope::ALL
        .iter()
        .position(|&s| s == scope)
        .unwrap_or(0) as i32;
    (LOCK_NAMESPACE + idx, LOCK_INSTALLATION_KEY)
}

struct RunCtx {
    clinic_id: Uuid,
    policy: RetentionPolicy,
    now: DateTime<Utc>,
    report: ScopeReport,
}

impl RunCtx {
    fn cutoff(&self, days: u32) -> DateTime<Utc> {
        self.now - Duration::days(i64::from(days))
    }
}

type PolicyProvider = Arc<dyn Fn() -> RetentionPolicy + Send + Sync>;
type ClockProvider = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// Batched retention runner with Postgres session advisory locking.
#[derive(Clone)]
pub struct RetentionRunner {
    pool: PgPool,
    policy: PolicyProvider,
    scopes: Vec<Scope>,
    now: ClockProvider,
    max_batches: usize,
}

impl RetentionRunner {
    /// Construct a runner with a static [`RetentionPolicy`] and default `Scope::Clinic`.
    pub fn new(pool: PgPool, policy: RetentionPolicy) -> Self {
        Self::with_policy_provider(pool, Arc::new(move || policy))
    }

    /// Construct a runner with a dynamic policy closure (re-evaluated on each pass).
    pub fn with_policy_provider(pool: PgPool, policy: PolicyProvider) -> Self {
        Self {
            pool,
            policy,
            scopes: vec![Scope::Clinic],
            now: Arc::new(Utc::now),
            max_batches: MAX_BATCHES_PER_GROUP,
        }
    }

    pub fn with_scopes(mut self, scopes: Vec<Scope>) -> Self {
        self.scopes = Scope::ALL
            .iter()
            .copied()
            .filter(|s| scopes.contains(s))
            .collect();
        self
    }

    pub fn with_clock(mut self, now: ClockProvider) -> Self {
        self.now = now;
        self
    }

    pub fn with_max_batches(mut self, max_batches: usize) -> Self {
        self.max_batches = max_batches.max(1);
        self
    }

    pub fn scopes(&self) -> &[Scope] {
        &self.scopes
    }

    /// Static convenience entry point: execute one full pass over `pool` with `policy`.
    pub async fn run(pool: &PgPool, policy: RetentionPolicy, dry_run: bool) -> Vec<ScopeReport> {
        let runner = Self::new(pool.clone(), policy);
        runner.run_all(dry_run).await
    }

    /// Run every configured scope; failures are captured in `ScopeReport.failed`.
    pub async fn run_all(&self, dry_run: bool) -> Vec<ScopeReport> {
        let mut reports = Vec::with_capacity(self.scopes.len());
        for &scope in &self.scopes {
            match self.run_scope(scope, dry_run).await {
                Ok(report) => reports.push(report),
                Err(err) => {
                    tracing::error!(error = %err, scope = scope.as_str(), "retention run failed");
                    let mut failed = ScopeReport::new(Uuid::nil(), scope, dry_run);
                    failed.failed.push("run".to_string());
                    reports.push(failed);
                }
            }
        }
        reports
    }

    /// Execute one retention scope protected by a non-blocking session advisory lock.
    pub async fn run_scope(
        &self,
        scope: Scope,
        dry_run: bool,
    ) -> Result<ScopeReport, sqlx::Error> {
        let clinic_id = read_installation_clinic_id(&self.pool).await?;
        let mut report = ScopeReport::new(clinic_id, scope, dry_run);

        let (key_a, key_b) = lock_keys(scope);
        let mut lock_conn = self.pool.acquire().await?;
        let acquired: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1, $2)")
            .bind(key_a)
            .bind(key_b)
            .fetch_one(&mut *lock_conn)
            .await?;

        if !acquired {
            report.status = RunStatus::SkippedLocked;
            tracing::info!(
                scope = scope.as_str(),
                "retention skipped: another runner holds the lock"
            );
            return Ok(report);
        }

        let mut ctx = RunCtx {
            clinic_id,
            policy: (self.policy)(),
            now: (self.now)(),
            report,
        };
        let started = Instant::now();

        match scope {
            Scope::Clinic => self.run_clinic(&mut ctx).await,
        }

        if !dry_run {
            self.write_audit(&mut ctx).await;
        }

        // Always release the session advisory lock; if unlock fails, close the connection so it
        // is not returned to the pool while still holding the lock.
        let unlock_res: Result<bool, sqlx::Error> =
            sqlx::query_scalar("SELECT pg_advisory_unlock($1, $2)")
                .bind(key_a)
                .bind(key_b)
                .fetch_one(&mut *lock_conn)
                .await;
        if let Err(err) = unlock_res {
            tracing::warn!(error = %err, "failed to release retention advisory lock; closing connection");
            let _ = lock_conn.close().await;
        }

        tracing::info!(
            dry_run,
            scope = scope.as_str(),
            counts = ?ctx.report.counts,
            capped = ?ctx.report.capped,
            failed = ?ctx.report.failed,
            ms = started.elapsed().as_millis() as u64,
            "{}",
            if dry_run { "retention dry run" } else { "retention run" }
        );

        Ok(ctx.report)
    }

    async fn run_clinic(&self, ctx: &mut RunCtx) {
        for rule in CLINIC_RULES {
            let days = (rule.days)(&ctx.policy);
            if days == 0 {
                ctx.report.disabled.push(rule.group.to_string());
                continue;
            }
            let cutoff = ctx.cutoff(days);
            if let Err(err) = self.execute_rule(ctx, rule, cutoff).await {
                tracing::error!(error = %err, group = rule.group, "retention group failed");
                ctx.report.failed.push(rule.group.to_string());
            }
        }
    }

    async fn execute_rule(
        &self,
        ctx: &mut RunCtx,
        rule: &DeleteRule,
        cutoff: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        if ctx.report.dry_run {
            let sql = count_sql(rule);
            let count: i64 = sqlx::query_scalar(&sql)
                .bind(ctx.clinic_id)
                .bind(cutoff)
                .fetch_one(&self.pool)
                .await?;
            ctx.report.add(rule.group, count);
            return Ok(());
        }

        let sql = delete_batch_sql(rule);
        let batch_size = i64::from(ctx.policy.batch_size.max(1));

        for _ in 0..self.max_batches {
            let mut tx = self.pool.begin().await?;
            let res = sqlx::query(&sql)
                .bind(ctx.clinic_id)
                .bind(cutoff)
                .bind(batch_size)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;

            let deleted = res.rows_affected() as i64;
            ctx.report.add(rule.group, deleted);
            if deleted < batch_size {
                return Ok(());
            }
        }

        ctx.report.capped.push(rule.group.to_string());
        Ok(())
    }

    async fn write_audit(&self, ctx: &mut RunCtx) {
        let mut counters = Map::new();
        for (group, &count) in &ctx.report.counts {
            counters.insert(group.clone(), Value::from(count.max(0)));
        }
        counters.insert(
            "capped_groups".to_string(),
            Value::from(ctx.report.capped.len() as u64),
        );
        counters.insert(
            "failed_groups".to_string(),
            Value::from(ctx.report.failed.len() as u64),
        );

        let res = sqlx::query(AUDIT_RUN_SQL)
            .bind(ctx.report.scope.as_str())
            .bind(sqlx::types::Json(Value::Object(counters)))
            .execute(&self.pool)
            .await;

        if let Err(err) = res {
            tracing::error!(error = %err, "retention audit row failed");
            ctx.report.failed.push("audit".to_string());
        }
    }
}
