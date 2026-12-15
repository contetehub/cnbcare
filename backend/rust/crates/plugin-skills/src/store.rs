//! Where the items and their versions are kept: the plugin's own `sk_` tables in Postgres
//! (`agent_rt.sk_item`, `agent_rt.sk_item_version`), scoped by tenant and agent. Queries are built
//! at run time, so the crate compiles without the tables.
//!
//! Every save writes a new version with the whole item, in the same transaction; going back to an
//! older version is a save of its text, so the history only grows.

use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::{PgPool, Row};

use crate::models::{Item, Version};

const SQL_LIST: &str = "SELECT id, kind, name, description, body, status, origin, scopes, meta, usage, \
     version, updated_by, created_at, updated_at FROM agent_rt.sk_item \
     WHERE tenant_id = $1 AND agent = $2 \
     AND (CAST($3 AS text) IS NULL OR kind = $3) \
     AND (CAST($4 AS text) IS NULL OR status = $4) ORDER BY kind, name";
const SQL_GET: &str = "SELECT id, kind, name, description, body, status, origin, scopes, meta, usage, \
     version, updated_by, created_at, updated_at FROM agent_rt.sk_item \
     WHERE tenant_id = $1 AND agent = $2 AND id = $3";
const SQL_TAKEN: &str = "SELECT 1 FROM agent_rt.sk_item WHERE tenant_id = $1 AND agent = $2 \
     AND kind = $3 AND name = $4 AND id <> $5";
const SQL_UPSERT: &str = "INSERT INTO agent_rt.sk_item (tenant_id, agent, id, kind, name, description, \
     body, status, origin, scopes, meta, usage, updated_by) \
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, CAST($11 AS jsonb), CAST($12 AS jsonb), $13) \
     ON CONFLICT (tenant_id, agent, id) DO UPDATE SET kind = EXCLUDED.kind, name = EXCLUDED.name, \
     description = EXCLUDED.description, body = EXCLUDED.body, status = EXCLUDED.status, \
     scopes = EXCLUDED.scopes, meta = EXCLUDED.meta, updated_by = EXCLUDED.updated_by, \
     version = agent_rt.sk_item.version + 1, updated_at = now() \
     RETURNING version, created_at, updated_at";
const SQL_ADD_VERSION: &str = "INSERT INTO agent_rt.sk_item_version (tenant_id, agent, item_id, version, \
     snapshot, changed_by, reason) VALUES ($1, $2, $3, $4, CAST($5 AS jsonb), $6, $7)";
const SQL_VERSIONS: &str = "SELECT item_id, version, snapshot, changed_by, reason, created_at \
     FROM agent_rt.sk_item_version WHERE tenant_id = $1 AND agent = $2 AND item_id = $3 \
     ORDER BY version DESC";
const SQL_TABLES: &str = "SELECT to_regclass('agent_rt.sk_item')::text, \
     to_regclass('agent_rt.sk_item_version')::text";

/// Message of a store whose tables are missing (the admin routes answer 503 with it).
pub const NO_TABLES: &str = "Bảng của plugin skills (agent_rt.sk_item, agent_rt.sk_item_version) chưa \
     được khởi tạo; hãy chạy migration plugin (agent db migrate-plugins).";

/// Why a store call failed.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// Another item of the same kind has this name.
    #[error("there is a {kind} named {name:?} already")]
    NameTaken {
        /// The item kind.
        kind: String,
        /// The name.
        name: String,
    },
    /// The plugin's tables do not exist yet.
    #[error("{NO_TABLES}")]
    NotReady,
    /// The database failed.
    #[error("the skills store failed: {0}")]
    Database(#[from] sqlx::Error),
}

/// The items of one tenant and agent in Postgres.
pub struct PostgresItemStore {
    pool: PgPool,
    tenant_id: String,
    agent: String,
    ready: AtomicBool,
}

impl PostgresItemStore {
    /// The store of `tenant_id` and `agent` in `pool`.
    pub fn new(pool: PgPool, tenant_id: impl Into<String>, agent: impl Into<String>) -> Self {
        Self {
            pool,
            tenant_id: tenant_id.into(),
            agent: agent.into(),
            ready: AtomicBool::new(false),
        }
    }

    /// Fails with [`StoreError::NotReady`] while the plugin's tables are missing; once they are
    /// found the check is not made again.
    pub async fn require_ready(&self) -> Result<(), StoreError> {
        if self.ready.load(Ordering::Relaxed) {
            return Ok(());
        }
        let row = sqlx::query(SQL_TABLES).fetch_one(&self.pool).await?;
        let item: Option<String> = row.try_get(0)?;
        let version: Option<String> = row.try_get(1)?;
        if item.is_none() || version.is_none() {
            return Err(StoreError::NotReady);
        }
        self.ready.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// The items, by kind then name, of `kind` and `status` when given.
    pub async fn list(
        &self,
        kind: Option<&str>,
        status: Option<&str>,
    ) -> Result<Vec<Item>, StoreError> {
        self.require_ready().await?;
        let rows = sqlx::query(SQL_LIST)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(kind)
            .bind(status)
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(item_of).collect()
    }

    /// The item `item_id`.
    pub async fn get(&self, item_id: &str) -> Result<Option<Item>, StoreError> {
        self.require_ready().await?;
        let row = sqlx::query(SQL_GET)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(item_id)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(item_of).transpose()
    }

    /// Creates the item (its `id` is new) or replaces it; returns it with its new version.
    pub async fn save(&self, item: &Item, by: &str, reason: &str) -> Result<Item, StoreError> {
        self.require_ready().await?;
        let taken = |err: sqlx::Error| match err
            .as_database_error()
            .and_then(|db| db.code())
            .as_deref()
        {
            Some("23505") => StoreError::NameTaken {
                kind: item.kind.clone(),
                name: item.name.clone(),
            },
            _ => StoreError::Database(err),
        };
        let mut tx = self.pool.begin().await?;
        let clash = sqlx::query(SQL_TAKEN)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(&item.kind)
            .bind(&item.name)
            .bind(&item.id)
            .fetch_optional(&mut *tx)
            .await?;
        if clash.is_some() {
            return Err(StoreError::NameTaken {
                kind: item.kind.clone(),
                name: item.name.clone(),
            });
        }
        let row = sqlx::query(SQL_UPSERT)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(&item.id)
            .bind(&item.kind)
            .bind(&item.name)
            .bind(&item.description)
            .bind(&item.body)
            .bind(&item.status)
            .bind(&item.origin)
            .bind(&item.scopes)
            .bind(Json(&item.meta))
            .bind(Json(&item.usage))
            .bind(by)
            .fetch_one(&mut *tx)
            .await
            .map_err(taken)?;
        let mut saved = item.clone();
        saved.version = row.try_get("version")?;
        saved.updated_by = by.to_string();
        saved.created_at = Some(row.try_get::<DateTime<Utc>, _>("created_at")?);
        saved.updated_at = Some(row.try_get::<DateTime<Utc>, _>("updated_at")?);
        sqlx::query(SQL_ADD_VERSION)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(&saved.id)
            .bind(saved.version)
            .bind(Json(saved.snapshot()))
            .bind(by)
            .bind(reason)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(saved)
    }

    /// The versions of `item_id`, newest first.
    pub async fn versions(&self, item_id: &str) -> Result<Vec<Version>, StoreError> {
        self.require_ready().await?;
        let rows = sqlx::query(SQL_VERSIONS)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(item_id)
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(|row| {
                Ok(Version {
                    item_id: row.try_get("item_id")?,
                    version: row.try_get("version")?,
                    snapshot: mapping(row.try_get("snapshot")?),
                    changed_by: row.try_get("changed_by")?,
                    reason: row.try_get("reason")?,
                    created_at: row.try_get("created_at")?,
                })
            })
            .collect()
    }
}

fn mapping(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        Value::String(text) => match serde_json::from_str(&text) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        },
        _ => Map::new(),
    }
}

fn item_of(row: &PgRow) -> Result<Item, StoreError> {
    Ok(Item {
        id: row.try_get("id")?,
        kind: row.try_get("kind")?,
        name: row.try_get("name")?,
        description: row.try_get("description")?,
        body: row.try_get("body")?,
        status: row.try_get("status")?,
        origin: row.try_get("origin")?,
        scopes: row.try_get("scopes")?,
        meta: mapping(row.try_get("meta")?),
        usage: mapping(row.try_get("usage")?),
        version: row.try_get("version")?,
        updated_by: row.try_get("updated_by")?,
        created_at: Some(row.try_get("created_at")?),
        updated_at: Some(row.try_get("updated_at")?),
    })
}
