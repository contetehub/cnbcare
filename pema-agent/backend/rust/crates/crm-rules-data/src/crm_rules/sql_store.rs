//! `CrmRuleStore` over Postgres (`clinic.*`) as role `be_app`.
//!
//! Ported 1:1 from `pema/clinic/crm_rules/sql_store.py`.
//! Uses runtime `sqlx::query` / `sqlx::query_as` only (no compile-time macros).

use std::collections::HashMap;
use std::str::FromStr;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use crm_contracts::common::{to_vn, VnDatetime, VN_TZ};
use crm_contracts::crm::{RuleKey, TaskPriority, TaskStatus};
use crm_contracts::{DomainError, DomainResult};

use crate::audit::db_error;
use crate::crm_rules::engine::{clinic_today, SUPERSEDED_RESOLUTION};
use crate::crm_rules::protocols::ProtocolConfig;
use crate::crm_rules::records::{
    AppointmentSnapshot, AppointmentStatus, ClinicCrmData, ExistingTask, PatientSnapshot,
    SessionSnapshot,
};
use crate::crm_rules::rules::{
    conditions_of, default_rules, json_object, rule_from_row, RuleConfig,
};
use crate::crm_rules::store::{CrmRuleStore, StoreChanges};

/// Insert the ten default rules a clinic lacks (idempotent; never overwrites a tuned rule).
pub async fn seed_default_rules(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
) -> Result<(), sqlx::Error> {
    for rule in default_rules() {
        let conditions = Value::Object(conditions_of(&rule));
        sqlx::query(
            "INSERT INTO clinic.crm_rule \
             (clinic_id, rule_key, name, trigger, delay_days, suggested_action, priority, active, conditions) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
             ON CONFLICT (clinic_id, rule_key) DO NOTHING",
        )
        .bind(clinic_id)
        .bind(rule.key.as_str())
        .bind(&rule.name)
        .bind(&rule.trigger)
        .bind(rule.delay_days)
        .bind(&rule.suggested_action)
        .bind(rule.priority.as_str())
        .bind(rule.active)
        .bind(sqlx::types::Json(conditions))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// Pool convenience wrapper for [`seed_default_rules`].
pub async fn seed_default_rules_pool(pool: &PgPool, clinic_id: Uuid) -> DomainResult<()> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    seed_default_rules(&mut tx, clinic_id)
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(())
}

#[derive(Debug)]
struct ProtocolRow {
    code: String,
    name: String,
    milestones: sqlx::types::Json<Value>,
    followup_days: Option<i32>,
    window_days: i32,
    active: bool,
}

impl<'r> FromRow<'r, PgRow> for ProtocolRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            code: row.try_get("code")?,
            name: row.try_get("name")?,
            milestones: row.try_get("milestones")?,
            followup_days: row.try_get("followup_days")?,
            window_days: row.try_get("window_days")?,
            active: row.try_get("active")?,
        })
    }
}

#[derive(Debug)]
struct RuleRow {
    rule_key: String,
    name: String,
    trigger: String,
    delay_days: i32,
    suggested_action: String,
    priority: String,
    active: bool,
    conditions: sqlx::types::Json<Value>,
}

impl<'r> FromRow<'r, PgRow> for RuleRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            rule_key: row.try_get("rule_key")?,
            name: row.try_get("name")?,
            trigger: row.try_get("trigger")?,
            delay_days: row.try_get("delay_days")?,
            suggested_action: row.try_get("suggested_action")?,
            priority: row.try_get("priority")?,
            active: row.try_get("active")?,
            conditions: row.try_get("conditions")?,
        })
    }
}

#[derive(Debug)]
struct ExistingTaskRow {
    task_key: String,
    rule_key: String,
    status: String,
}

impl<'r> FromRow<'r, PgRow> for ExistingTaskRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            task_key: row.try_get("task_key")?,
            rule_key: row.try_get("rule_key")?,
            status: row.try_get("status")?,
        })
    }
}

#[derive(Debug)]
struct PatientRow {
    id: Uuid,
    code: String,
    doctor_id: Option<Uuid>,
    cs_owner_id: Option<Uuid>,
    birth_date: Option<NaiveDate>,
    marketing_opt_out: bool,
    recommendation_at: Option<NaiveDate>,
    expected_visit_source: Option<String>,
    expected_visit_reason: Option<String>,
    last_protocol_session_id: Option<String>,
    reactivated_at: Option<DateTime<Utc>>,
}

impl<'r> FromRow<'r, PgRow> for PatientRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            code: row.try_get("code")?,
            doctor_id: row.try_get("doctor_id")?,
            cs_owner_id: row.try_get("cs_owner_id")?,
            birth_date: row.try_get("birth_date")?,
            marketing_opt_out: row.try_get("marketing_opt_out")?,
            recommendation_at: row.try_get("recommendation_at")?,
            expected_visit_source: row.try_get("expected_visit_source")?,
            expected_visit_reason: row.try_get("expected_visit_reason")?,
            last_protocol_session_id: row.try_get("last_protocol_session_id")?,
            reactivated_at: row.try_get("reactivated_at")?,
        })
    }
}

#[derive(Debug)]
struct SessionRow {
    id: String,
    patient_id: Uuid,
    day: NaiveDate,
    protocol_id: Option<String>,
}

impl<'r> FromRow<'r, PgRow> for SessionRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            patient_id: row.try_get("patient_id")?,
            day: row.try_get("day")?,
            protocol_id: row.try_get("protocol_id")?,
        })
    }
}

#[derive(Debug)]
struct AppointmentRow {
    id: String,
    patient_id: Uuid,
    starts_at: DateTime<Utc>,
    status: String,
    cancelled_at: Option<DateTime<Utc>>,
    missed_at: Option<DateTime<Utc>>,
}

impl<'r> FromRow<'r, PgRow> for AppointmentRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            patient_id: row.try_get("patient_id")?,
            starts_at: row.try_get("starts_at")?,
            status: row.try_get("status")?,
            cancelled_at: row.try_get("cancelled_at")?,
            missed_at: row.try_get("missed_at")?,
        })
    }
}

#[derive(Debug)]
struct PlanAggRow {
    patient_id: Uuid,
    total: i32,
    completed: i32,
    first_plan_id: Option<String>,
}

impl<'r> FromRow<'r, PgRow> for PlanAggRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            patient_id: row.try_get("patient_id")?,
            total: row.try_get("total")?,
            completed: row.try_get("completed")?,
            first_plan_id: row.try_get("first_plan_id")?,
        })
    }
}

fn parse_protocol_row(row: ProtocolRow) -> DomainResult<ProtocolConfig> {
    let mut milestones = HashMap::new();
    if let Value::Array(items) = &row.milestones.0 {
        for item in items {
            let entry = json_object(item);
            let Some(raw_key) = entry.get("rule_key").and_then(Value::as_str) else {
                continue;
            };
            let Some(day) = entry.get("day").and_then(Value::as_i64) else {
                continue;
            };
            let key = RuleKey::from_str(raw_key)
                .map_err(|e| DomainError::internal(format!("invalid protocol rule_key: {e}")))?;
            milestones.insert(key, i32::try_from(day).unwrap_or(0));
        }
    }
    Ok(ProtocolConfig {
        code: row.code,
        name: row.name,
        milestones,
        followup_days: row.followup_days,
        window_days: row.window_days,
        active: row.active,
    })
}

/// Postgres-backed implementation of [`CrmRuleStore`].
#[derive(Debug, Clone)]
pub struct SqlCrmRuleStore {
    pool: PgPool,
}

impl SqlCrmRuleStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    async fn load_protocols(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        clinic_id: Uuid,
    ) -> DomainResult<HashMap<String, ProtocolConfig>> {
        let rows: Vec<ProtocolRow> = sqlx::query_as(
            "SELECT code, name, milestones, followup_days, window_days, active \
             FROM clinic.protocol WHERE clinic_id = $1",
        )
        .bind(clinic_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(db_error)?;

        let mut map = HashMap::with_capacity(rows.len());
        for row in rows {
            let cfg = parse_protocol_row(row)?;
            map.insert(cfg.code.clone(), cfg);
        }
        Ok(map)
    }

    async fn load_rules(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        clinic_id: Uuid,
    ) -> DomainResult<Vec<RuleConfig>> {
        let rows: Vec<RuleRow> = sqlx::query_as(
            "SELECT rule_key, name, trigger, delay_days, suggested_action, priority, active, conditions \
             FROM clinic.crm_rule WHERE clinic_id = $1",
        )
        .bind(clinic_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(db_error)?;

        let mut by_key: HashMap<RuleKey, RuleConfig> = HashMap::with_capacity(rows.len());
        for row in rows {
            let key = RuleKey::from_str(&row.rule_key)
                .map_err(|e| DomainError::internal(format!("invalid rule_key in DB: {e}")))?;
            let priority = TaskPriority::from_str(&row.priority)
                .map_err(|e| DomainError::internal(format!("invalid priority in DB: {e}")))?;
            let cond = json_object(&row.conditions.0);
            by_key.insert(
                key,
                rule_from_row(
                    key,
                    row.name,
                    row.trigger,
                    row.delay_days,
                    row.suggested_action,
                    priority,
                    row.active,
                    &cond,
                ),
            );
        }

        let ordered = default_rules()
            .into_iter()
            .filter_map(|d| by_key.remove(&d.key))
            .collect();
        Ok(ordered)
    }

    async fn load_patients(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        clinic_id: Uuid,
        day_start: DateTime<Utc>,
    ) -> DomainResult<Vec<PatientSnapshot>> {
        let patient_rows: Vec<PatientRow> = sqlx::query_as(
            "SELECT id, code, doctor_id, cs_owner_id, birth_date, marketing_opt_out, recommendation_at, \
             expected_visit_source, expected_visit_reason, last_protocol_session_id, reactivated_at \
             FROM clinic.patient WHERE clinic_id = $1 ORDER BY code",
        )
        .bind(clinic_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(db_error)?;

        let session_rows: Vec<SessionRow> = sqlx::query_as(
            "SELECT id::text AS id, patient_id, (performed_at AT TIME ZONE 'Asia/Ho_Chi_Minh')::date AS day, \
             protocol_id FROM clinic.treatment_session WHERE clinic_id = $1 AND status = 'completed'",
        )
        .bind(clinic_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(db_error)?;

        let appointment_rows: Vec<AppointmentRow> = sqlx::query_as(
            "SELECT id::text AS id, patient_id, starts_at, status, cancelled_at, missed_at \
             FROM clinic.appointment WHERE clinic_id = $1 \
             AND (status IN ('cancelled', 'missed') OR starts_at >= $2)",
        )
        .bind(clinic_id)
        .bind(day_start)
        .fetch_all(&mut **tx)
        .await
        .map_err(db_error)?;

        let plan_rows: Vec<PlanAggRow> = sqlx::query_as(
            "SELECT patient_id, sum(total_sessions)::int AS total, \
             sum(completed_sessions)::int AS completed, \
             (array_agg(id::text ORDER BY created_at, id))[1] AS first_plan_id \
             FROM clinic.treatment_plan WHERE clinic_id = $1 AND status IN ('planned', 'active') \
             GROUP BY patient_id",
        )
        .bind(clinic_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(db_error)?;

        let mut sessions_by_patient: HashMap<Uuid, Vec<SessionSnapshot>> = HashMap::new();
        for r in session_rows {
            sessions_by_patient
                .entry(r.patient_id)
                .or_default()
                .push(SessionSnapshot {
                    id: r.id,
                    day: r.day,
                    protocol_id: r.protocol_id,
                });
        }

        let mut appts_by_patient: HashMap<Uuid, Vec<AppointmentSnapshot>> = HashMap::new();
        for r in appointment_rows {
            let status = AppointmentStatus::from_str(&r.status).map_err(|e| {
                DomainError::internal(format!("invalid appointment status in DB: {e}"))
            })?;
            appts_by_patient
                .entry(r.patient_id)
                .or_default()
                .push(AppointmentSnapshot {
                    id: r.id,
                    starts_at: to_vn(r.starts_at),
                    status,
                    cancelled_at: r.cancelled_at.map(to_vn),
                    missed_at: r.missed_at.map(to_vn),
                });
        }

        let plans_by_patient: HashMap<Uuid, PlanAggRow> = plan_rows
            .into_iter()
            .map(|r| (r.patient_id, r))
            .collect();

        let mut snapshots = Vec::with_capacity(patient_rows.len());
        for r in patient_rows {
            let mut own_sessions = sessions_by_patient.remove(&r.id).unwrap_or_default();
            own_sessions.sort_by_key(|s| s.day);
            let last_visit = own_sessions.last().map(|s| s.day);
            let plan = plans_by_patient.get(&r.id);

            snapshots.push(PatientSnapshot {
                id: r.id,
                code: r.code,
                doctor_id: r.doctor_id,
                cs_owner_id: r.cs_owner_id,
                last_visit,
                total_sessions: plan.map(|p| p.total).unwrap_or(0),
                completed_sessions: plan.map(|p| p.completed).unwrap_or(0),
                sessions: own_sessions,
                appointments: appts_by_patient.remove(&r.id).unwrap_or_default(),
                birth_date: r.birth_date,
                marketing_opt_out: r.marketing_opt_out,
                recommendation_at: r.recommendation_at,
                expected_visit_source: r.expected_visit_source,
                expected_visit_reason: r.expected_visit_reason,
                last_protocol_session_id: r.last_protocol_session_id,
                reactivated_at: r.reactivated_at.map(to_vn),
                first_plan_id: plan.and_then(|p| p.first_plan_id.clone()),
            });
        }

        Ok(snapshots)
    }

    async fn insert_tasks(
        tx: &mut Transaction<'_, Postgres>,
        clinic_id: Uuid,
        changes: &StoreChanges,
    ) -> DomainResult<usize> {
        let mut inserted = 0usize;
        for t in &changes.new_tasks {
            let related_appt = t
                .related_appointment_id
                .as_deref()
                .map(Uuid::parse_str)
                .transpose()
                .map_err(|e| {
                    DomainError::internal(format!("invalid related_appointment_id uuid: {e}"))
                })?;
            let related_plan = t
                .related_plan_id
                .as_deref()
                .map(Uuid::parse_str)
                .transpose()
                .map_err(|e| {
                    DomainError::internal(format!("invalid related_plan_id uuid: {e}"))
                })?;

            let res = sqlx::query(
                "INSERT INTO clinic.crm_task \
                 (clinic_id, task_key, patient_id, rule_key, reason, priority, status, \
                  owner_user_id, due_at, suggested_action, source_event_id, related_appointment_id, \
                  related_plan_id, created_at) \
                 VALUES ($1, $2, $3, $4, $5, $6, 'open', $7, $8, $9, $10, $11, $12, $13) \
                 ON CONFLICT (clinic_id, task_key) DO NOTHING",
            )
            .bind(clinic_id)
            .bind(&t.task_key)
            .bind(t.patient_id)
            .bind(t.rule_key.as_str())
            .bind(&t.reason)
            .bind(t.priority.as_str())
            .bind(t.owner_user_id)
            .bind(t.due_at.with_timezone(&Utc))
            .bind(&t.suggested_action)
            .bind(&t.source_event_id)
            .bind(related_appt)
            .bind(related_plan)
            .bind(t.created_at.with_timezone(&Utc))
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;

            inserted += res.rows_affected() as usize;
        }
        Ok(inserted)
    }
}

#[async_trait]
impl CrmRuleStore for SqlCrmRuleStore {
    async fn ensure_rules(&self, clinic_id: Uuid) -> DomainResult<()> {
        seed_default_rules_pool(&self.pool, clinic_id).await
    }

    async fn load(&self, clinic_id: Uuid, now: VnDatetime) -> DomainResult<ClinicCrmData> {
        let today = clinic_today(now);
        let day_start_local = VN_TZ
            .from_local_datetime(
                &today
                    .and_hms_opt(0, 0, 0)
                    .expect("00:00:00 is always valid"),
            )
            .single()
            .expect("+07:00 is a fixed offset");
        let day_start = day_start_local.with_timezone(&Utc);

        let mut tx = self.pool.begin().await.map_err(db_error)?;
        let rules = self.load_rules(&mut tx, clinic_id).await?;
        let patients = self.load_patients(&mut tx, clinic_id, day_start).await?;
        let task_rows: Vec<ExistingTaskRow> = sqlx::query_as(
            "SELECT task_key, rule_key, status FROM clinic.crm_task WHERE clinic_id = $1",
        )
        .bind(clinic_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        let protocols = self.load_protocols(&mut tx, clinic_id).await?;
        tx.commit().await.map_err(db_error)?;

        let mut existing_tasks = Vec::with_capacity(task_rows.len());
        for t in task_rows {
            let rule_key = RuleKey::from_str(&t.rule_key)
                .map_err(|e| DomainError::internal(format!("invalid task rule_key in DB: {e}")))?;
            let status = TaskStatus::from_str(&t.status)
                .map_err(|e| DomainError::internal(format!("invalid task status in DB: {e}")))?;
            existing_tasks.push(ExistingTask {
                task_key: t.task_key,
                rule_key,
                status,
            });
        }

        Ok(ClinicCrmData {
            rules,
            patients,
            existing_tasks,
            protocols,
        })
    }

    async fn apply(&self, clinic_id: Uuid, changes: &StoreChanges) -> DomainResult<usize> {
        let mut tx = self.pool.begin().await.map_err(db_error)?;

        let inserted = if changes.new_tasks.is_empty() {
            0
        } else {
            Self::insert_tasks(&mut tx, clinic_id, changes).await?
        };

        let superseded = if changes.superseded_keys.is_empty() {
            0usize
        } else {
            let res = sqlx::query(
                "UPDATE clinic.crm_task \
                 SET status = 'superseded', resolution = $3, resolved_at = $4, version = version + 1 \
                 WHERE clinic_id = $1 \
                 AND task_key = ANY($2) \
                 AND status IN ('open', 'rescheduled') \
                 AND rule_key <> 'manual'",
            )
            .bind(clinic_id)
            .bind(&changes.superseded_keys)
            .bind(SUPERSEDED_RESOLUTION)
            .bind(changes.now.with_timezone(&Utc))
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
            res.rows_affected() as usize
        };

        for u in &changes.patient_updates {
            sqlx::query(
                "UPDATE clinic.patient \
                 SET recommendation_at = $3, expected_visit_source = $4, expected_visit_reason = $5, \
                     last_protocol_session_id = $6, version = version + 1 \
                 WHERE clinic_id = $1 AND id = $2",
            )
            .bind(clinic_id)
            .bind(u.patient_id)
            .bind(u.recommendation_at)
            .bind(&u.expected_visit_source)
            .bind(&u.expected_visit_reason)
            .bind(&u.last_protocol_session_id)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        }

        if inserted > 0 || superseded > 0 || !changes.patient_updates.is_empty() {
            let details = json!({
                "new_tasks": inserted,
                "superseded": superseded,
                "patient_updates": changes.patient_updates.len(),
            });
            sqlx::query(
                "INSERT INTO clinic.audit_log (clinic_id, actor_type, action, entity_type, details) \
                 VALUES ($1, 'system', 'crm_rules.run', 'crm_rule', $2)",
            )
            .bind(clinic_id)
            .bind(sqlx::types::Json(details))
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        }

        tx.commit().await.map_err(db_error)?;
        Ok(inserted)
    }
}
