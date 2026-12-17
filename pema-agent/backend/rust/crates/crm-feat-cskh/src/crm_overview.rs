//! Read-only CRM overview: lifecycle stage & at-risk segments, per-segment patient listing,
//! and read-only view of the ten automation rules.
//!
//! 1:1 Rust port of `pema/clinic/actions/crm_overview.py`.

use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use crm_auth_http::extractors::VALIDATION_FAILED_MESSAGE;
use crm_contracts::common::{now_vn, Page};
use crm_contracts::crm::{
    CrmRuleOut, CrmSegmentCount, CrmSegmentKey, CrmSegmentPatientOut, CrmSegmentsOut, RuleKey,
    TaskPriority,
};
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::{is_doctor_scoped, require, ActionContext, Permission};
use crm_db_core::{map_db_err, ClinicDb, FREE_APPOINTMENT_STATUSES};
use crm_domain::profile::RiskLevel;
use crm_rules_data::crm_rules::{
    clinic_today, compute_profile, default_rules, json_object, CrmRuleStore, ProfileView,
    SqlCrmRuleStore,
};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, Row};
use uuid::Uuid;

/// The five lifecycle stage segment keys (displayed before `at_risk`).
pub const STAGE_KEYS: [CrmSegmentKey; 5] = [
    CrmSegmentKey::New,
    CrmSegmentKey::Returning,
    CrmSegmentKey::Treating,
    CrmSegmentKey::Dormant,
    CrmSegmentKey::Reactivated,
];

struct SegmentPatientDbRow {
    id: Uuid,
    full_name: String,
    version: i32,
    cs_owner_name: Option<String>,
}

impl<'r> FromRow<'r, PgRow> for SegmentPatientDbRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            full_name: row.try_get("full_name")?,
            version: row.try_get("version")?,
            cs_owner_name: row.try_get("cs_owner_name")?,
        })
    }
}

struct RuleDbRow {
    id: Uuid,
    rule_key: String,
    name: String,
    trigger: String,
    delay_days: i32,
    suggested_action: String,
    priority: String,
    active: bool,
    conditions: sqlx::types::Json<Value>,
    version: i32,
}

impl<'r> FromRow<'r, PgRow> for RuleDbRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            rule_key: row.try_get("rule_key")?,
            name: row.try_get("name")?,
            trigger: row.try_get("trigger")?,
            delay_days: row.try_get("delay_days")?,
            suggested_action: row.try_get("suggested_action")?,
            priority: row.try_get("priority")?,
            active: row.try_get("active")?,
            conditions: row.try_get("conditions")?,
            version: row.try_get("version")?,
        })
    }
}

async fn load_profiles(
    db: &ClinicDb,
    ctx: &ActionContext,
) -> DomainResult<Vec<(Uuid, String, ProfileView)>> {
    let current = now_vn();
    let store = SqlCrmRuleStore::new(db.pool().clone());
    let data = store.load(ctx.clinic_id, current).await?;
    let today = clinic_today(current);

    let allowed: Option<HashSet<Uuid>> = if is_doctor_scoped(ctx) {
        match ctx.actor_user_id {
            Some(me) => {
                let ids: Vec<Uuid> = sqlx::query_scalar(
                    r#"
                    SELECT p.id
                    FROM clinic.patient p
                    WHERE p.clinic_id = $1
                      AND (
                          p.doctor_id = $2
                          OR EXISTS (
                              SELECT 1
                              FROM clinic.appointment a
                              WHERE a.clinic_id = p.clinic_id
                                AND a.patient_id = p.id
                                AND a.doctor_id = $2
                                AND NOT (a.status = ANY($3))
                          )
                      )
                    "#,
                )
                .bind(ctx.clinic_id)
                .bind(me)
                .bind(&FREE_APPOINTMENT_STATUSES[..])
                .fetch_all(db.pool())
                .await
                .map_err(map_db_err)?;
                Some(ids.into_iter().collect())
            }
            None => Some(HashSet::new()),
        }
    } else {
        None
    };

    let mut out = Vec::with_capacity(data.patients.len());
    for patient in &data.patients {
        if let Some(ref set) = allowed {
            if !set.contains(&patient.id) {
                continue;
            }
        }
        let profile = compute_profile(patient, today);
        out.push((patient.id, patient.code.clone(), profile));
    }
    Ok(out)
}

fn in_segment(profile: &ProfileView, key: CrmSegmentKey) -> bool {
    if key == CrmSegmentKey::AtRisk {
        profile.risk_level == RiskLevel::High
    } else {
        profile.lifecycle_stage.as_str() == key.as_str()
    }
}

/// Customer lifecycle stage and at-risk counts (`GET /api/v1/crm/segments`).
pub async fn segments(db: &ClinicDb, ctx: &ActionContext) -> DomainResult<CrmSegmentsOut> {
    require(ctx, Permission::CrmTaskRead)?;

    let profiles = load_profiles(db, ctx).await?;
    let mut keys = Vec::with_capacity(STAGE_KEYS.len() + 1);
    keys.extend_from_slice(&STAGE_KEYS);
    keys.push(CrmSegmentKey::AtRisk);

    let counts: Vec<CrmSegmentCount> = keys
        .into_iter()
        .map(|key| {
            let count = profiles
                .iter()
                .filter(|(_, _, p)| in_segment(p, key))
                .count() as i64;
            CrmSegmentCount { key, count }
        })
        .collect();

    let marketing_opt_out = profiles
        .iter()
        .filter(|(_, _, p)| p.marketing_opt_out)
        .count() as i64;

    Ok(CrmSegmentsOut {
        total_patients: profiles.len() as i64,
        segments: counts,
        marketing_opt_out,
    })
}

/// Patients belonging to one CRM segment, sorted most overdue first then by patient code
/// (`GET /api/v1/crm/segments/:segment/patients`).
pub async fn segment_patients(
    db: &ClinicDb,
    ctx: &ActionContext,
    key: CrmSegmentKey,
    limit: i64,
    offset: i64,
) -> DomainResult<Page<CrmSegmentPatientOut>> {
    require(ctx, Permission::CrmTaskRead)?;
    if !(1..=200).contains(&limit) || offset < 0 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }

    let mut members: Vec<(Uuid, String, ProfileView)> = load_profiles(db, ctx)
        .await?
        .into_iter()
        .filter(|(_, _, profile)| in_segment(profile, key))
        .collect();

    members.sort_by(|a, b| {
        b.2.overdue_days
            .cmp(&a.2.overdue_days)
            .then_with(|| a.1.cmp(&b.1))
    });

    let total = members.len() as i64;
    let start = usize::try_from(offset).unwrap_or(usize::MAX);
    let take = usize::try_from(limit).unwrap_or(0);
    let page: Vec<(Uuid, String, ProfileView)> = members.into_iter().skip(start).take(take).collect();

    let mut patient_rows: HashMap<Uuid, SegmentPatientDbRow> = HashMap::with_capacity(page.len());
    if !page.is_empty() {
        let ids: Vec<Uuid> = page.iter().map(|(pid, _, _)| *pid).collect();
        let fetched: Vec<SegmentPatientDbRow> = sqlx::query_as(
            r#"
            SELECT
                p.id,
                p.full_name,
                p.version,
                u.display_name AS cs_owner_name
            FROM clinic.patient p
            LEFT JOIN clinic.user_account u
              ON u.id = p.cs_owner_id AND u.clinic_id = p.clinic_id
            WHERE p.clinic_id = $1
              AND p.id = ANY($2)
            "#,
        )
        .bind(ctx.clinic_id)
        .bind(&ids)
        .fetch_all(db.pool())
        .await
        .map_err(map_db_err)?;

        for row in fetched {
            patient_rows.insert(row.id, row);
        }
    }

    let mut items = Vec::with_capacity(page.len());
    for (pid, code, profile) in page {
        let Some(row) = patient_rows.get(&pid) else {
            continue;
        };
        let lifecycle_stage = CrmSegmentKey::from_str(profile.lifecycle_stage.as_str())
            .map_err(|_| {
                tracing::error!(
                    stage = profile.lifecycle_stage.as_str(),
                    "unexpected lifecycle stage in crm_overview"
                );
                DomainError::internal("Dữ liệu nhóm khách hàng không hợp lệ.")
            })?;
        items.push(CrmSegmentPatientOut {
            patient_id: pid,
            patient_code: code,
            full_name: row.full_name.clone(),
            version: row.version,
            lifecycle_stage,
            last_visit_at: profile.last_visit_at,
            expected_next_visit_at: profile.expected_next_visit_at,
            overdue_days: i32::try_from(profile.overdue_days).unwrap_or(i32::MAX),
            remaining_sessions: profile.remaining,
            risk_level: profile.risk_level.as_str().to_string(),
            marketing_opt_out: profile.marketing_opt_out,
            cs_owner_name: row.cs_owner_name.clone(),
        });
    }

    Ok(Page::new(items, total, limit, offset))
}

/// Read-only list of the ten automation rules in canonical order (`GET /api/v1/crm/rules`).
/// Seeds default rules idempotently if missing.
pub async fn list_rules(db: &ClinicDb, ctx: &ActionContext) -> DomainResult<Vec<CrmRuleOut>> {
    require(ctx, Permission::CrmTaskRead)?;

    let store = SqlCrmRuleStore::new(db.pool().clone());
    store.ensure_rules(ctx.clinic_id).await?;

    let rows: Vec<RuleDbRow> = sqlx::query_as(
        r#"
        SELECT
            id, rule_key, name, trigger, delay_days, suggested_action,
            priority, active, conditions, version
        FROM clinic.crm_rule
        WHERE clinic_id = $1
        "#,
    )
    .bind(ctx.clinic_id)
    .fetch_all(db.pool())
    .await
    .map_err(map_db_err)?;

    let mut by_key: HashMap<RuleKey, CrmRuleOut> = HashMap::with_capacity(rows.len());
    for row in rows {
        let key = RuleKey::from_str(&row.rule_key).map_err(|_| {
            tracing::error!(rule_key = %row.rule_key, "invalid rule_key in clinic.crm_rule");
            DomainError::internal("Dữ liệu quy tắc chăm sóc không hợp lệ.")
        })?;
        let priority = TaskPriority::from_str(&row.priority).map_err(|_| {
            tracing::error!(priority = %row.priority, "invalid priority in clinic.crm_rule");
            DomainError::internal("Dữ liệu quy tắc chăm sóc không hợp lệ.")
        })?;
        by_key.insert(
            key,
            CrmRuleOut {
                id: row.id,
                rule_key: key,
                name: row.name,
                trigger: row.trigger,
                delay_days: row.delay_days,
                suggested_action: row.suggested_action,
                priority,
                active: row.active,
                conditions: json_object(&row.conditions.0),
                version: row.version,
            },
        );
    }

    let ordered = default_rules()
        .into_iter()
        .filter_map(|d| by_key.remove(&d.key))
        .collect();
    Ok(ordered)
}
