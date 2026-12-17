//! One run of the CRM rules for a clinic: load, decide (pure), persist staff tasks.
//!
//! Ported 1:1 from `pema/clinic/crm_rules/runner.py`.
//! Respects boundary invariant L3: creates staff tasks only, never sends messages to patients.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crm_contracts::common::{now_vn, VnDatetime};
use crm_contracts::{DomainResult, LiveEventType, LivePublisher, NoopLivePublisher};

use crate::crm_rules::engine::run_rules;
use crate::crm_rules::sql_store::SqlCrmRuleStore;
use crate::crm_rules::store::{CrmRuleStore, StoreChanges};

/// Summary returned by one run of the CRM rule engine for a clinic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunReport {
    pub clinic_id: Uuid,
    pub patients: usize,
    pub candidates: usize,
    pub tasks_created: usize,
    pub tasks_superseded: usize,
    pub patients_updated: usize,
}

/// Orchestrator: `store.ensure_rules -> store.load -> run_rules -> store.apply -> emit_live`.
pub struct CrmRulesRunner<S: CrmRuleStore = SqlCrmRuleStore> {
    store: S,
    publisher: Arc<dyn LivePublisher>,
}

impl<S: CrmRuleStore> CrmRulesRunner<S> {
    pub fn new(store: S) -> Self {
        Self {
            store,
            publisher: Arc::new(NoopLivePublisher),
        }
    }

    pub fn with_publisher(store: S, publisher: Arc<dyn LivePublisher>) -> Self {
        Self { store, publisher }
    }

    /// Execute one idempotent rules pass for `clinic_id` at `now` (defaults to `now_vn()`).
    pub async fn run_for_clinic(
        &self,
        clinic_id: Uuid,
        now: Option<VnDatetime>,
    ) -> DomainResult<RunReport> {
        let moment = now.unwrap_or_else(now_vn);
        self.store.ensure_rules(clinic_id).await?;
        let data = self.store.load(clinic_id, moment).await?;

        let outcome = run_rules(
            &data.patients,
            &data.rules,
            &data.existing_tasks,
            moment,
            Some(&data.protocols),
        );

        let changes = StoreChanges {
            new_tasks: outcome.new_tasks,
            superseded_keys: outcome.superseded_keys,
            patient_updates: outcome.patient_updates,
            now: moment,
        };
        let superseded_count = changes.superseded_keys.len();
        let patients_updated_count = changes.patient_updates.len();

        let inserted = self.store.apply(clinic_id, &changes).await?;

        if inserted > 0 || superseded_count > 0 {
            self.publisher.emit(LiveEventType::TasksChanged, None);
        }

        let report = RunReport {
            clinic_id,
            patients: data.patients.len(),
            candidates: outcome.candidates.len(),
            tasks_created: inserted,
            tasks_superseded: superseded_count,
            patients_updated: patients_updated_count,
        };

        tracing::info!(
            clinic_id = %clinic_id,
            patients = report.patients,
            candidates = report.candidates,
            tasks_created = report.tasks_created,
            tasks_superseded = report.tasks_superseded,
            patients_updated = report.patients_updated,
            "crm rules run"
        );

        Ok(report)
    }
}

impl CrmRulesRunner<SqlCrmRuleStore> {
    /// Convenience one-shot runner directly over a Postgres pool.
    pub async fn run_clinic(pool: &PgPool, clinic_id: Uuid) -> DomainResult<RunReport> {
        let runner = Self::new(SqlCrmRuleStore::new(pool.clone()));
        runner.run_for_clinic(clinic_id, None).await
    }

    /// Convenience one-shot runner over a Postgres pool with optional clock and live publisher.
    pub async fn run_clinic_with(
        pool: &PgPool,
        clinic_id: Uuid,
        now: Option<VnDatetime>,
        publisher: Option<Arc<dyn LivePublisher>>,
    ) -> DomainResult<RunReport> {
        let store = SqlCrmRuleStore::new(pool.clone());
        let runner = match publisher {
            Some(pub_) => Self::with_publisher(store, pub_),
            None => Self::new(store),
        };
        runner.run_for_clinic(clinic_id, now).await
    }
}
