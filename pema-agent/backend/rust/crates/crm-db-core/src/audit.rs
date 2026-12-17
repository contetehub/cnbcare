//! Append-only `clinic.audit_log` writer, idempotency replay lookup, and admin reader.
//!
//! 1:1 Rust port of `pema/clinic/audit/recorder.py` and `pema/clinic/actions/audit_logs.py`.

use std::str::FromStr;

use chrono::{DateTime, Utc};
use crm_contracts::admin::AuditLogOut;
use crm_contracts::common::{to_vn, JsonObject, Page};
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::{require, ActionContext, ActionSource, ActorType, Permission, Role};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::{FromRow, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::common::map_db_err;
use crate::db::ClinicDb;

/// Keys that must never appear in `clinic.audit_log.details`: they would put PII or clinical text
/// into the append-only audit log (matches `pema/clinic/audit/recorder.py`).
pub const FORBIDDEN_DETAIL_KEYS: &[&str] = &[
    "text",
    "body",
    "content",
    "message",
    "draft_text",
    "final_text",
    "note",
    "reason_text",
    "full_name",
    "name",
    "display_name",
    "phone",
    "email",
    "address",
    "birth_date",
    "password",
    "token",
];

/// Validate that `details` carries no forbidden PII/clinical-text key (case-insensitive).
pub fn check_details(details: &JsonObject) -> DomainResult<()> {
    let mut bad: Vec<&str> = Vec::new();
    for key in details.keys() {
        let lower = key.to_ascii_lowercase();
        if FORBIDDEN_DETAIL_KEYS.iter().any(|&f| f == lower) {
            bad.push(key.as_str());
        }
    }
    if !bad.is_empty() {
        bad.sort_unstable();
        tracing::error!(forbidden_keys = ?bad, "refused audit details containing forbidden PII keys");
        return Err(DomainError::internal(
            "Chi tiết nhật ký kiểm toán không được chứa khóa dữ liệu nhạy cảm.",
        ));
    }
    Ok(())
}

/// Insert one append-only row into `clinic.audit_log` inside the caller's transaction and return
/// its generated `id`.
///
/// Automatically merges `idempotency_key` (when set on `ctx`) and `source` (when
/// `ctx.source != ActionSource::Ui`) if not already present in `details`.
pub async fn record(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    action: &str,
    entity_type: &str,
    entity_id: Option<&str>,
    details: Option<JsonObject>,
) -> DomainResult<i64> {
    if let Some(ref map) = details {
        check_details(map)?;
    }

    let mut merged = details.unwrap_or_default();
    if let Some(ref key) = ctx.idempotency_key {
        if !key.is_empty() && !merged.contains_key("idempotency_key") {
            merged.insert("idempotency_key".to_string(), Value::String(key.clone()));
        }
    }
    if ctx.source != ActionSource::Ui && !merged.contains_key("source") {
        merged.insert(
            "source".to_string(),
            Value::String(ctx.source.as_str().to_string()),
        );
    }

    let details_json = if merged.is_empty() {
        None
    } else {
        Some(Json(merged))
    };

    let id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO clinic.audit_log (
            clinic_id,
            actor_type,
            actor_user_id,
            actor_role,
            action,
            entity_type,
            entity_id,
            request_id,
            details
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
        RETURNING id
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(ctx.actor_type.as_str())
    .bind(ctx.actor_user_id)
    .bind(ctx.actor_role.map(Role::as_str))
    .bind(action)
    .bind(entity_type)
    .bind(entity_id)
    .bind(ctx.request_id.as_deref())
    .bind(details_json)
    .fetch_one(&mut **tx)
    .await
    .map_err(map_db_err)?;

    Ok(id)
}

/// Find the `entity_id` that `ctx.idempotency_key` already created with `action`.
pub async fn find_replayed_entity(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    action: &str,
) -> DomainResult<Option<String>> {
    let Some(key) = ctx.idempotency_key.as_deref().filter(|k| !k.is_empty()) else {
        return Ok(None);
    };

    let found: Option<Option<String>> = sqlx::query_scalar(
        r#"
        SELECT entity_id
        FROM clinic.audit_log
        WHERE clinic_id = $1
          AND action = $2
          AND actor_type = $3
          AND details->>'idempotency_key' = $4
        ORDER BY id ASC
        LIMIT 1
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(action)
    .bind(ctx.actor_type.as_str())
    .bind(key)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    Ok(found.flatten())
}

/// Return `true` when `ctx.idempotency_key` already executed `action` on `entity_id`.
pub async fn find_replay(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    action: &str,
    entity_id: &str,
) -> DomainResult<bool> {
    let Some(key) = ctx.idempotency_key.as_deref().filter(|k| !k.is_empty()) else {
        return Ok(false);
    };

    let found: Option<i64> = sqlx::query_scalar(
        r#"
        SELECT id
        FROM clinic.audit_log
        WHERE clinic_id = $1
          AND action = $2
          AND entity_id = $3
          AND details->>'idempotency_key' = $4
        LIMIT 1
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(action)
    .bind(entity_id)
    .bind(key)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    Ok(found.is_some())
}

/// Filter parameters for [`list_audit_logs`].
#[derive(Debug, Clone)]
pub struct AuditLogFilter {
    pub actor_user_id: Option<Uuid>,
    pub action: Option<String>,
    pub entity_type: Option<String>,
    pub occurred_from: Option<DateTime<Utc>>,
    pub occurred_to: Option<DateTime<Utc>>,
    pub limit: i64,
    pub offset: i64,
}

impl Default for AuditLogFilter {
    fn default() -> Self {
        Self {
            actor_user_id: None,
            action: None,
            entity_type: None,
            occurred_from: None,
            occurred_to: None,
            limit: 50,
            offset: 0,
        }
    }
}

struct AuditLogRow {
    id: i64,
    occurred_at: DateTime<Utc>,
    actor_type: String,
    actor_user_id: Option<Uuid>,
    actor_role: Option<String>,
    action: String,
    entity_type: String,
    entity_id: Option<String>,
    request_id: Option<String>,
    details: Option<Json<JsonObject>>,
}

impl<'r> FromRow<'r, PgRow> for AuditLogRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            occurred_at: row.try_get("occurred_at")?,
            actor_type: row.try_get("actor_type")?,
            actor_user_id: row.try_get("actor_user_id")?,
            actor_role: row.try_get("actor_role")?,
            action: row.try_get("action")?,
            entity_type: row.try_get("entity_type")?,
            entity_id: row.try_get("entity_id")?,
            request_id: row.try_get("request_id")?,
            details: row.try_get("details")?,
        })
    }
}

impl AuditLogRow {
    fn into_out(self) -> DomainResult<AuditLogOut> {
        let actor_type = ActorType::from_str(&self.actor_type).map_err(|_| {
            tracing::error!(actor_type = %self.actor_type, "invalid actor_type stored in audit_log");
            DomainError::internal("Dữ liệu nhật ký kiểm toán không hợp lệ.")
        })?;
        let actor_role = match self.actor_role {
            Some(ref r) => Some(Role::from_str(r).map_err(|_| {
                tracing::error!(actor_role = %r, "invalid actor_role stored in audit_log");
                DomainError::internal("Dữ liệu nhật ký kiểm toán không hợp lệ.")
            })?),
            None => None,
        };
        Ok(AuditLogOut {
            id: self.id,
            occurred_at: to_vn(self.occurred_at),
            actor_type,
            actor_user_id: self.actor_user_id,
            actor_role,
            action: self.action,
            entity_type: self.entity_type,
            entity_id: self.entity_id,
            request_id: self.request_id,
            details: self.details.map(|j| j.0),
        })
    }
}

/// Paginated reader for `clinic.audit_log` (requires `Permission::AdminLogs`).
pub async fn list_audit_logs(
    db: &ClinicDb,
    ctx: &ActionContext,
    filter: &AuditLogFilter,
) -> DomainResult<Page<AuditLogOut>> {
    require(ctx, Permission::AdminLogs)?;

    let action = filter.action.as_deref().filter(|s| !s.is_empty());
    let entity_type = filter.entity_type.as_deref().filter(|s| !s.is_empty());

    let mut tx = db.begin().await?;

    let total: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM clinic.audit_log
        WHERE clinic_id = $1
          AND ($2::uuid IS NULL OR actor_user_id = $2)
          AND ($3::text IS NULL OR action = $3)
          AND ($4::text IS NULL OR entity_type = $4)
          AND ($5::timestamptz IS NULL OR occurred_at >= $5)
          AND ($6::timestamptz IS NULL OR occurred_at < $6)
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(filter.actor_user_id)
    .bind(action)
    .bind(entity_type)
    .bind(filter.occurred_from)
    .bind(filter.occurred_to)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let rows: Vec<AuditLogRow> = sqlx::query_as(
        r#"
        SELECT
            id,
            occurred_at,
            actor_type,
            actor_user_id,
            actor_role,
            action,
            entity_type,
            entity_id,
            request_id,
            details
        FROM clinic.audit_log
        WHERE clinic_id = $1
          AND ($2::uuid IS NULL OR actor_user_id = $2)
          AND ($3::text IS NULL OR action = $3)
          AND ($4::text IS NULL OR entity_type = $4)
          AND ($5::timestamptz IS NULL OR occurred_at >= $5)
          AND ($6::timestamptz IS NULL OR occurred_at < $6)
        ORDER BY occurred_at DESC, id DESC
        LIMIT $7 OFFSET $8
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(filter.actor_user_id)
    .bind(action)
    .bind(entity_type)
    .bind(filter.occurred_from)
    .bind(filter.occurred_to)
    .bind(filter.limit)
    .bind(filter.offset)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    tx.commit().await.map_err(map_db_err)?;

    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(row.into_out()?);
    }
    Ok(Page::new(items, total, filter.limit, filter.offset))
}
