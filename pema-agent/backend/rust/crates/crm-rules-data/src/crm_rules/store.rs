//! Persistence port (`CrmRuleStore`) and in-memory reference implementation.
//!
//! Ported 1:1 from `pema/clinic/crm_rules/store.py`.

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use uuid::Uuid;

use crm_contracts::common::VnDatetime;
use crm_contracts::crm::TaskStatus;
use crm_contracts::DomainResult;

use crate::crm_rules::protocols::ProtocolConfig;
use crate::crm_rules::records::{
    is_open_status, ClinicCrmData, ExistingTask, PatientCrmUpdate, PatientSnapshot, TaskCandidate,
};
use crate::crm_rules::rules::{default_rules, RuleConfig};

/// Everything one rule run decided, to be applied atomically in a single transaction.
#[derive(Debug, Clone)]
pub struct StoreChanges {
    pub new_tasks: Vec<TaskCandidate>,
    pub superseded_keys: Vec<String>,
    pub patient_updates: Vec<PatientCrmUpdate>,
    pub now: VnDatetime,
}

/// Persistence port used by [`crate::crm_rules::runner::CrmRulesRunner`].
#[async_trait]
pub trait CrmRuleStore: Send + Sync {
    /// Seed the ten default rules of a clinic that has none (idempotent).
    async fn ensure_rules(&self, clinic_id: Uuid) -> DomainResult<()>;

    /// Load a clinic's rules, patient snapshots, stored task keys, and protocols.
    async fn load(&self, clinic_id: Uuid, now: VnDatetime) -> DomainResult<ClinicCrmData>;

    /// Apply `changes` atomically (audited). Returns how many tasks were actually inserted.
    async fn apply(&self, clinic_id: Uuid, changes: &StoreChanges) -> DomainResult<usize>;
}

/// Audit summary entry stored by [`MemoryCrmRuleStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryAuditEntry {
    pub new_tasks: usize,
    pub superseded: usize,
    pub patient_updates: usize,
}

#[derive(Debug, Default)]
struct MemoryState {
    rules: Vec<RuleConfig>,
    patients: HashMap<Uuid, PatientSnapshot>,
    tasks: HashMap<String, ExistingTask>,
    protocols: HashMap<String, ProtocolConfig>,
    created: HashMap<String, TaskCandidate>,
    superseded_at: HashMap<String, VnDatetime>,
    audit: Vec<MemoryAuditEntry>,
}

/// In-memory reference implementation matching the exact semantics of `SqlCrmRuleStore`.
#[derive(Debug)]
pub struct MemoryCrmRuleStore {
    state: Mutex<MemoryState>,
}

impl MemoryCrmRuleStore {
    pub fn new(
        rules: Vec<RuleConfig>,
        patients: Vec<PatientSnapshot>,
        tasks: Vec<ExistingTask>,
        protocols: HashMap<String, ProtocolConfig>,
    ) -> Self {
        let state = MemoryState {
            rules,
            patients: patients.into_iter().map(|p| (p.id, p)).collect(),
            tasks: tasks.into_iter().map(|t| (t.task_key.clone(), t)).collect(),
            protocols,
            created: HashMap::new(),
            superseded_at: HashMap::new(),
            audit: Vec::new(),
        };
        Self {
            state: Mutex::new(state),
        }
    }

    pub fn created_tasks(&self) -> Vec<TaskCandidate> {
        self.state
            .lock()
            .expect("memory store lock poisoned")
            .created
            .values()
            .cloned()
            .collect()
    }

    pub fn audit_entries(&self) -> Vec<MemoryAuditEntry> {
        self.state
            .lock()
            .expect("memory store lock poisoned")
            .audit
            .clone()
    }
}

#[async_trait]
impl CrmRuleStore for MemoryCrmRuleStore {
    async fn ensure_rules(&self, _clinic_id: Uuid) -> DomainResult<()> {
        let mut guard = self.state.lock().expect("memory store lock poisoned");
        if guard.rules.is_empty() {
            guard.rules = default_rules();
        }
        Ok(())
    }

    async fn load(&self, _clinic_id: Uuid, _now: VnDatetime) -> DomainResult<ClinicCrmData> {
        let guard = self.state.lock().expect("memory store lock poisoned");
        Ok(ClinicCrmData {
            rules: guard.rules.clone(),
            patients: guard.patients.values().cloned().collect(),
            existing_tasks: guard.tasks.values().cloned().collect(),
            protocols: guard.protocols.clone(),
        })
    }

    async fn apply(&self, _clinic_id: Uuid, changes: &StoreChanges) -> DomainResult<usize> {
        let mut guard = self.state.lock().expect("memory store lock poisoned");
        let mut inserted = 0usize;
        for task in &changes.new_tasks {
            if guard.tasks.contains_key(&task.task_key) {
                continue;
            }
            guard.tasks.insert(
                task.task_key.clone(),
                ExistingTask {
                    task_key: task.task_key.clone(),
                    rule_key: task.rule_key,
                    status: TaskStatus::Open,
                },
            );
            guard.created.insert(task.task_key.clone(), task.clone());
            inserted += 1;
        }
        for key in &changes.superseded_keys {
            if let Some(current) = guard.tasks.get_mut(key) {
                if is_open_status(current.status) {
                    current.status = TaskStatus::Superseded;
                    guard.superseded_at.insert(key.clone(), changes.now);
                }
            }
        }
        for update in &changes.patient_updates {
            if let Some(patient) = guard.patients.get_mut(&update.patient_id) {
                patient.recommendation_at = Some(update.recommendation_at);
                patient.expected_visit_source = Some(update.expected_visit_source.clone());
                patient.expected_visit_reason = Some(update.expected_visit_reason.clone());
                patient.last_protocol_session_id = Some(update.last_protocol_session_id.clone());
            }
        }
        guard.audit.push(MemoryAuditEntry {
            new_tasks: inserted,
            superseded: changes.superseded_keys.len(),
            patient_updates: changes.patient_updates.len(),
        });
        Ok(inserted)
    }
}
