//! Treatment follow-up protocols (`clinic.protocol`).
//!
//! 1:1 Rust port of `pema/clinic/actions/protocols.py`.

use std::collections::HashSet;
use std::str::FromStr;
use std::sync::LazyLock;

use crm_auth_http::extractors::VALIDATION_FAILED_MESSAGE;
use crm_contracts::catalog::{
    ProtocolCreate, ProtocolMilestone, ProtocolOut, ProtocolUpdate, CODE_PATTERN,
};
use crm_contracts::common::JsonObject;
use crm_contracts::crm::RuleKey;
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::{require, require_any, ActionContext, Permission};
use crm_db_core::{
    audit, check_version, is_unique_violation, map_db_err, not_found, version_conflict, ClinicDb,
};
use crm_rules_data::crm_rules::rules::PROTOCOL_RULE_KEYS;
use regex::Regex;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::{FromRow, Postgres, Row, Transaction};
use uuid::Uuid;

pub const READ_PERMISSIONS: &[Permission] = &[Permission::AdminRules, Permission::SessionWrite];

const MAX_NAME_CHARS: usize = 120;
const MAX_MILESTONES: usize = 3;
const MAX_DAYS: i32 = 365;

static CODE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(CODE_PATTERN).expect("valid protocol code regex"));

struct ProtocolRow {
    id: Uuid,
    code: String,
    name: String,
    milestones: Json<Value>,
    followup_days: Option<i32>,
    window_days: i32,
    active: bool,
    version: i32,
}

impl<'r> FromRow<'r, PgRow> for ProtocolRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            code: row.try_get("code")?,
            name: row.try_get("name")?,
            milestones: row.try_get("milestones")?,
            followup_days: row.try_get("followup_days")?,
            window_days: row.try_get("window_days")?,
            active: row.try_get("active")?,
            version: row.try_get("version")?,
        })
    }
}

fn parse_milestones(value: &Value) -> DomainResult<Vec<ProtocolMilestone>> {
    let arr = value.as_array().ok_or_else(|| {
        tracing::error!("clinic.protocol.milestones is not a JSON array");
        DomainError::internal("Dữ liệu giao thức theo dõi không hợp lệ.")
    })?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let key_str = item
            .get("rule_key")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                tracing::error!("clinic.protocol.milestones entry missing rule_key");
                DomainError::internal("Dữ liệu giao thức theo dõi không hợp lệ.")
            })?;
        let rule_key = RuleKey::from_str(key_str).map_err(|_| {
            tracing::error!(rule_key = %key_str, "invalid rule_key in clinic.protocol.milestones");
            DomainError::internal("Dữ liệu giao thức theo dõi không hợp lệ.")
        })?;
        let day_i64 = item
            .get("day")
            .and_then(Value::as_i64)
            .ok_or_else(|| {
                tracing::error!("clinic.protocol.milestones entry missing integer day");
                DomainError::internal("Dữ liệu giao thức theo dõi không hợp lệ.")
            })?;
        let day = i32::try_from(day_i64).map_err(|_| {
            tracing::error!(day = day_i64, "milestone day out of i32 range");
            DomainError::internal("Dữ liệu giao thức theo dõi không hợp lệ.")
        })?;
        out.push(ProtocolMilestone { rule_key, day });
    }
    Ok(out)
}

fn milestones_json(milestones: &[ProtocolMilestone]) -> Value {
    Value::Array(
        milestones
            .iter()
            .map(|m| json!({"rule_key": m.rule_key.as_str(), "day": m.day}))
            .collect(),
    )
}

fn protocol_out(row: &ProtocolRow) -> DomainResult<ProtocolOut> {
    Ok(ProtocolOut {
        id: row.id,
        code: row.code.clone(),
        name: row.name.clone(),
        milestones: parse_milestones(&row.milestones.0)?,
        followup_days: row.followup_days,
        window_days: row.window_days,
        active: row.active,
        version: row.version,
    })
}

/// Validate protocol milestone keys (`d1`/`d3`/`d7`, unique, within `window_days`).
pub fn check_milestones(milestones: &[ProtocolMilestone], window_days: i32) -> DomainResult<()> {
    let mut seen: HashSet<RuleKey> = HashSet::with_capacity(milestones.len());
    for m in milestones {
        if !PROTOCOL_RULE_KEYS.contains(&m.rule_key) {
            return Err(DomainError::validation_failed(
                "Mốc theo dõi chỉ gồm D+1, D+3 và D+7.",
            ));
        }
        if !seen.insert(m.rule_key) {
            return Err(DomainError::validation_failed(
                "Mỗi mốc theo dõi chỉ khai báo một lần.",
            ));
        }
    }
    if let Some(late) = milestones.iter().find(|m| m.day > window_days) {
        return Err(DomainError::validation_failed(format!(
            "Mốc ngày {} vượt quá cửa sổ áp dụng {window_days} ngày.",
            late.day
        )));
    }
    Ok(())
}

fn validate_milestone_bounds(milestones: &[ProtocolMilestone]) -> DomainResult<()> {
    if milestones.len() > MAX_MILESTONES {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    for m in milestones {
        if !(0..=MAX_DAYS).contains(&m.day) {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    Ok(())
}

fn validate_name(name: &str) -> DomainResult<()> {
    let len = name.chars().count();
    if len == 0 || len > MAX_NAME_CHARS {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    Ok(())
}

fn validate_create(payload: &ProtocolCreate) -> DomainResult<()> {
    if !CODE_RE.is_match(&payload.code) {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    validate_name(&payload.name)?;
    validate_milestone_bounds(&payload.milestones)?;
    if let Some(fd) = payload.followup_days {
        if !(1..=MAX_DAYS).contains(&fd) {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    if !(1..=MAX_DAYS).contains(&payload.window_days) {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    Ok(())
}

fn validate_update(payload: &ProtocolUpdate) -> DomainResult<()> {
    if let Some(ref name) = payload.name {
        validate_name(name)?;
    }
    if let Some(ref milestones) = payload.milestones {
        validate_milestone_bounds(milestones)?;
    }
    if let Some(Some(fd)) = payload.followup_days {
        if !(1..=MAX_DAYS).contains(&fd) {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    if let Some(window) = payload.window_days {
        if !(1..=MAX_DAYS).contains(&window) {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    Ok(())
}

async fn load_protocol_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    protocol_id: Uuid,
) -> DomainResult<ProtocolRow> {
    let row: Option<ProtocolRow> = sqlx::query_as(
        r#"
        SELECT id, code, name, milestones, followup_days, window_days, active, version
        FROM clinic.protocol
        WHERE id = $1
          AND clinic_id = $2
        LIMIT 1
        "#,
    )
    .bind(protocol_id)
    .bind(ctx.clinic_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    row.ok_or_else(|| not_found("giao thức"))
}

/// List clinic follow-up protocols (`GET /protocols`).
pub async fn list_protocols(
    db: &ClinicDb,
    ctx: &ActionContext,
) -> DomainResult<Vec<ProtocolOut>> {
    require_any(ctx, READ_PERMISSIONS)?;

    let mut tx = db.begin().await?;
    let rows: Vec<ProtocolRow> = sqlx::query_as(
        r#"
        SELECT id, code, name, milestones, followup_days, window_days, active, version
        FROM clinic.protocol
        WHERE clinic_id = $1
        ORDER BY code ASC
        "#,
    )
    .bind(ctx.clinic_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    tx.commit().await.map_err(map_db_err)?;

    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        out.push(protocol_out(row)?);
    }
    Ok(out)
}

/// Create a follow-up protocol (`POST /protocols`).
pub async fn create_protocol(
    db: &ClinicDb,
    ctx: &ActionContext,
    payload: ProtocolCreate,
) -> DomainResult<ProtocolOut> {
    require(ctx, Permission::AdminRules)?;
    validate_create(&payload)?;
    check_milestones(&payload.milestones, payload.window_days)?;

    let mut tx = db.begin().await?;
    let ms_json = milestones_json(&payload.milestones);
    let inserted: Result<ProtocolRow, sqlx::Error> = sqlx::query_as(
        r#"
        INSERT INTO clinic.protocol (
            clinic_id, code, name, milestones, followup_days, window_days, active
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        RETURNING id, code, name, milestones, followup_days, window_days, active, version
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(&payload.code)
    .bind(&payload.name)
    .bind(Json(&ms_json))
    .bind(payload.followup_days)
    .bind(payload.window_days)
    .bind(payload.active)
    .fetch_one(&mut *tx)
    .await;

    let row = match inserted {
        Ok(r) => r,
        Err(err) if is_unique_violation(&err) => {
            return Err(DomainError::validation_failed("Mã giao thức đã tồn tại."));
        }
        Err(err) => return Err(map_db_err(err)),
    };

    let mut details = JsonObject::new();
    details.insert("code".to_string(), json!(&row.code));
    details.insert("milestones".to_string(), json!(payload.milestones.len()));
    details.insert("followup_days".to_string(), json!(row.followup_days));
    audit::record(
        &mut tx,
        ctx,
        "protocol.create",
        "protocol",
        Some(&row.id.to_string()),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    protocol_out(&row)
}

/// Edit milestones, review day, window, name, or active flag (`PATCH /protocols/:protocol_id`).
pub async fn update_protocol(
    db: &ClinicDb,
    ctx: &ActionContext,
    protocol_id: Uuid,
    payload: ProtocolUpdate,
) -> DomainResult<ProtocolOut> {
    require(ctx, Permission::AdminRules)?;
    validate_update(&payload)?;

    let mut tx = db.begin().await?;
    let row = load_protocol_tx(&mut tx, ctx, protocol_id).await?;
    check_version(row.version, payload.version)?;

    let next_window = payload.window_days.unwrap_or(row.window_days);
    let current_milestones = parse_milestones(&row.milestones.0)?;
    let effective_milestones: &[ProtocolMilestone] = payload
        .milestones
        .as_deref()
        .unwrap_or(&current_milestones);
    check_milestones(effective_milestones, next_window)?;

    let mut next_name = row.name.clone();
    let mut next_milestones_json = row.milestones.0.clone();
    let mut next_followup_days = row.followup_days;
    let mut next_active = row.active;
    let mut changed: Vec<&'static str> = Vec::new();

    if let Some(ref name) = payload.name {
        if name != &row.name {
            next_name = name.clone();
            changed.push("name");
        }
    }
    if let Some(ref ms) = payload.milestones {
        let candidate_json = milestones_json(ms);
        if candidate_json != row.milestones.0 {
            next_milestones_json = candidate_json;
            changed.push("milestones");
        }
    }
    if let Some(fd) = payload.followup_days {
        if fd != row.followup_days {
            next_followup_days = fd;
            changed.push("followup_days");
        }
    }
    if let Some(window) = payload.window_days {
        if window != row.window_days {
            changed.push("window_days");
        }
    }
    if let Some(active) = payload.active {
        if active != row.active {
            next_active = active;
            changed.push("active");
        }
    }

    if changed.is_empty() {
        tx.commit().await.map_err(map_db_err)?;
        return protocol_out(&row);
    }

    let maybe_updated: Option<ProtocolRow> = sqlx::query_as(
        r#"
        UPDATE clinic.protocol
        SET name = $1,
            milestones = $2,
            followup_days = $3,
            window_days = $4,
            active = $5,
            version = version + 1
        WHERE id = $6
          AND clinic_id = $7
          AND version = $8
        RETURNING id, code, name, milestones, followup_days, window_days, active, version
        "#,
    )
    .bind(&next_name)
    .bind(Json(&next_milestones_json))
    .bind(next_followup_days)
    .bind(next_window)
    .bind(next_active)
    .bind(row.id)
    .bind(ctx.clinic_id)
    .bind(row.version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let updated = maybe_updated.ok_or_else(version_conflict)?;

    let mut details = JsonObject::new();
    details.insert("changed_fields".to_string(), json!(changed));
    audit::record(
        &mut tx,
        ctx,
        "protocol.update",
        "protocol",
        Some(&updated.id.to_string()),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    protocol_out(&updated)
}
