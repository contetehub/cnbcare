//! Admin of the ten automation rules: list and tune (`/admin/rules`).
//!
//! Ported 1:1 from `pema/clinic/crm_rules/admin.py`.
//! Authorization is enforced here (staff user with `Permission::AdminRules`: owner or manager).

use std::collections::HashMap;
use std::str::FromStr;

use async_trait::async_trait;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgPool, Row};
use uuid::Uuid;

use crm_contracts::crm::{CrmRuleOut, CrmRuleUpdate, RuleKey, TaskPriority};
use crm_contracts::{has_permission, ActionContext, ActorType, DomainError, DomainResult, Permission};

use crate::audit::db_error;
use crate::crm_rules::rules::{default_rules, json_object};
use crate::crm_rules::sql_store::seed_default_rules;

const RULES_FORBIDDEN_MESSAGE: &str = "Bạn không có quyền xem hoặc chỉnh quy tắc chăm sóc.";
const RULE_NOT_FOUND_MESSAGE: &str = "Không tìm thấy quy tắc.";
const RULE_VERSION_CONFLICT_MESSAGE: &str =
    "Quy tắc đã được người khác sửa. Hãy tải lại rồi thử lại.";

/// Deny by default: only a signed-in staff user holding [`Permission::AdminRules`] (owner/manager).
pub fn require_rules_admin(ctx: &ActionContext) -> DomainResult<()> {
    if ctx.actor_type != ActorType::User || !has_permission(ctx, Permission::AdminRules) {
        return Err(DomainError::forbidden(RULES_FORBIDDEN_MESSAGE));
    }
    Ok(())
}

/// Names of fields set by an update payload (`version` is the optimistic lock, not a field change).
pub fn changed_fields(body: &CrmRuleUpdate) -> Vec<&'static str> {
    let mut fields = Vec::new();
    if body.active.is_some() {
        fields.push("active");
    }
    if body.delay_days.is_some() {
        fields.push("delay_days");
    }
    if body.priority.is_some() {
        fields.push("priority");
    }
    if body.suggested_action.is_some() {
        fields.push("suggested_action");
    }
    fields.sort_unstable();
    fields
}

/// Admin service trait for listing and tuning the ten CRM automation rules.
#[async_trait]
pub trait CrmRuleAdminService: Send + Sync {
    async fn list_rules(&self, ctx: &ActionContext) -> DomainResult<Vec<CrmRuleOut>>;

    async fn update_rule(
        &self,
        ctx: &ActionContext,
        rule_key: RuleKey,
        body: &CrmRuleUpdate,
    ) -> DomainResult<CrmRuleOut>;
}

#[derive(Debug)]
struct AdminRuleRow {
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

impl<'r> FromRow<'r, PgRow> for AdminRuleRow {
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

fn row_to_out(row: AdminRuleRow) -> DomainResult<CrmRuleOut> {
    let rule_key = RuleKey::from_str(&row.rule_key)
        .map_err(|e| DomainError::internal(format!("invalid rule_key in DB: {e}")))?;
    let priority = TaskPriority::from_str(&row.priority)
        .map_err(|e| DomainError::internal(format!("invalid priority in DB: {e}")))?;
    Ok(CrmRuleOut {
        id: row.id,
        rule_key,
        name: row.name,
        trigger: row.trigger,
        delay_days: row.delay_days,
        suggested_action: row.suggested_action,
        priority,
        active: row.active,
        conditions: json_object(&row.conditions.0),
        version: row.version,
    })
}

/// Postgres-backed implementation of [`CrmRuleAdminService`].
#[derive(Debug, Clone)]
pub struct SqlCrmRuleAdminService {
    pool: PgPool,
}

impl SqlCrmRuleAdminService {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

#[async_trait]
impl CrmRuleAdminService for SqlCrmRuleAdminService {
    async fn list_rules(&self, ctx: &ActionContext) -> DomainResult<Vec<CrmRuleOut>> {
        require_rules_admin(ctx)?;
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        seed_default_rules(&mut tx, ctx.clinic_id)
            .await
            .map_err(db_error)?;

        let rows: Vec<AdminRuleRow> = sqlx::query_as(
            "SELECT id, rule_key, name, trigger, delay_days, suggested_action, priority, active, \
             conditions, version FROM clinic.crm_rule WHERE clinic_id = $1",
        )
        .bind(ctx.clinic_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;

        let mut by_key: HashMap<RuleKey, CrmRuleOut> = HashMap::with_capacity(rows.len());
        for row in rows {
            let out = row_to_out(row)?;
            by_key.insert(out.rule_key, out);
        }

        let ordered = default_rules()
            .into_iter()
            .filter_map(|d| by_key.remove(&d.key))
            .collect();
        Ok(ordered)
    }

    async fn update_rule(
        &self,
        ctx: &ActionContext,
        rule_key: RuleKey,
        body: &CrmRuleUpdate,
    ) -> DomainResult<CrmRuleOut> {
        require_rules_admin(ctx)?;
        if rule_key == RuleKey::Manual {
            return Err(DomainError::not_found(RULE_NOT_FOUND_MESSAGE));
        }
        if let Some(delay) = body.delay_days {
            if delay < 0 {
                return Err(DomainError::validation_failed(
                    "Số ngày trễ không được âm.",
                ));
            }
        }
        if let Some(ref action) = body.suggested_action {
            if action.trim().is_empty() {
                return Err(DomainError::validation_failed(
                    "Gợi ý xử lý không được để trống.",
                ));
            }
        }

        let fields = changed_fields(body);
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        seed_default_rules(&mut tx, ctx.clinic_id)
            .await
            .map_err(db_error)?;

        let updated: Option<AdminRuleRow> = sqlx::query_as(
            "UPDATE clinic.crm_rule SET \
             active = COALESCE($4, active), \
             delay_days = COALESCE($5, delay_days), \
             priority = COALESCE($6, priority), \
             suggested_action = COALESCE($7, suggested_action), \
             version = version + 1 \
             WHERE clinic_id = $1 AND rule_key = $2 AND version = $3 \
             RETURNING id, rule_key, name, trigger, delay_days, suggested_action, priority, active, \
             conditions, version",
        )
        .bind(ctx.clinic_id)
        .bind(rule_key.as_str())
        .bind(body.version)
        .bind(body.active)
        .bind(body.delay_days)
        .bind(body.priority.map(|p| p.as_str()))
        .bind(body.suggested_action.as_deref())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?;

        let row = match updated {
            Some(row) => row,
            None => {
                let exists: Option<i32> = sqlx::query_scalar(
                    "SELECT 1 FROM clinic.crm_rule WHERE clinic_id = $1 AND rule_key = $2",
                )
                .bind(ctx.clinic_id)
                .bind(rule_key.as_str())
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?;
                if exists.is_none() {
                    return Err(DomainError::not_found(RULE_NOT_FOUND_MESSAGE));
                }
                return Err(DomainError::version_conflict(RULE_VERSION_CONFLICT_MESSAGE));
            }
        };

        let out = row_to_out(row)?;
        let details = json!({
            "fields": fields,
            "version": out.version,
        });
        sqlx::query(
            "INSERT INTO clinic.audit_log \
             (clinic_id, actor_type, actor_user_id, actor_role, action, entity_type, entity_id, request_id, details) \
             VALUES ($1, 'user', $2, $3, 'crm_rule.update', 'crm_rule', $4, $5, $6)",
        )
        .bind(ctx.clinic_id)
        .bind(ctx.actor_user_id)
        .bind(ctx.actor_role.map(|r| r.as_str()))
        .bind(rule_key.as_str())
        .bind(ctx.request_id.as_deref())
        .bind(sqlx::types::Json(details))
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;

        tx.commit().await.map_err(db_error)?;
        Ok(out)
    }
}
