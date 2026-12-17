//! Append-only `clinic.audit_log` writer and shared installation helpers.
//!
//! Ported 1:1 from `pema/clinic/audit/recorder.py` and `pema/core/db.py`.

use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crm_contracts::{ActionContext, ActionSource, DomainError, DomainResult, JsonObject};

/// Keys that must never appear in `clinic.audit_log.details` (PII or clinical text guard).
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

/// Ensure `details` contains no known PII or clinical text keys.
pub fn check_details(details: Option<&JsonObject>) -> DomainResult<()> {
    let Some(map) = details else {
        return Ok(());
    };
    let mut bad: Vec<&str> = map
        .keys()
        .filter(|k| {
            let lower = k.to_ascii_lowercase();
            FORBIDDEN_DETAIL_KEYS.iter().any(|&f| f == lower)
        })
        .map(String::as_str)
        .collect();
    if !bad.is_empty() {
        bad.sort_unstable();
        return Err(DomainError::internal(format!(
            "audit details must not carry PII keys: {:?}",
            bad
        )));
    }
    Ok(())
}

/// Insert one append-only row into `clinic.audit_log` inside an active transaction.
pub async fn record_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    action: &str,
    entity_type: &str,
    entity_id: Option<&str>,
    details: Option<JsonObject>,
) -> DomainResult<i64> {
    check_details(details.as_ref())?;
    let mut merged = details.unwrap_or_default();
    if let Some(ref idem) = ctx.idempotency_key {
        merged
            .entry("idempotency_key".to_string())
            .or_insert_with(|| Value::String(idem.clone()));
    }
    if ctx.source != ActionSource::Ui {
        merged
            .entry("source".to_string())
            .or_insert_with(|| Value::String(ctx.source.as_str().to_string()));
    }

    let details_param = if merged.is_empty() {
        None
    } else {
        Some(sqlx::types::Json(merged))
    };

    let id: i64 = sqlx::query_scalar(
        "INSERT INTO clinic.audit_log \
         (clinic_id, actor_type, actor_user_id, actor_role, action, entity_type, entity_id, request_id, details) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
         RETURNING id",
    )
    .bind(ctx.clinic_id)
    .bind(ctx.actor_type.as_str())
    .bind(ctx.actor_user_id)
    .bind(ctx.actor_role.map(|r| r.as_str()))
    .bind(action)
    .bind(entity_type)
    .bind(entity_id)
    .bind(ctx.request_id.as_deref())
    .bind(details_param)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;

    Ok(id)
}

/// Read the singleton installation clinic id via `ctx.the_clinic_id()`.
pub async fn read_installation_clinic_id(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar("SELECT ctx.the_clinic_id()")
        .fetch_one(pool)
        .await
}

/// Map a database error to an internal `DomainError` without leaking sensitive row data.
pub(crate) fn db_error(err: sqlx::Error) -> DomainError {
    tracing::error!(error = %err, "database query failed");
    DomainError::internal("Lỗi cơ sở dữ liệu.")
}
