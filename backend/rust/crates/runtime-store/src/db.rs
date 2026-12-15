//! PostgreSQL connection pool wrapper and transient-connection retry helper for `agent_rt`.

use std::future::Future;
use std::time::Duration;

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use tracing::warn;

use crate::db_roles::libpq_url;

pub const RETRY_DELAY_MS: u64 = 200;
pub const DEFAULT_MAX_CONNECTIONS: u32 = 10;
pub const DEFAULT_ACQUIRE_TIMEOUT_S: u64 = 10;

/// Thin wrapper around a `sqlx::PgPool` pointing at the agent database.
#[derive(Debug, Clone)]
pub struct AgentDatabase {
    pool: PgPool,
}

impl AgentDatabase {
    pub fn from_pool(pool: PgPool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub async fn connect(url: &str) -> anyhow::Result<Self> {
        Self::connect_with_size(url, DEFAULT_MAX_CONNECTIONS).await
    }

    pub async fn connect_with_size(url: &str, max_connections: u32) -> anyhow::Result<Self> {
        let normalized = libpq_url(url)?;
        let options: PgConnectOptions = normalized.parse()?;
        let pool = PgPoolOptions::new()
            .max_connections(max_connections.max(1))
            .acquire_timeout(Duration::from_secs(DEFAULT_ACQUIRE_TIMEOUT_S))
            .test_before_acquire(true)
            .connect_with(options)
            .await?;
        Ok(Self { pool })
    }

    pub async fn close(&self) {
        self.pool.close().await;
    }
}

/// Returns true when a `sqlx::Error` looks like a dropped or interrupted database connection.
pub fn is_connection_error(err: &sqlx::Error) -> bool {
    match err {
        sqlx::Error::Io(_)
        | sqlx::Error::PoolTimedOut
        | sqlx::Error::PoolClosed
        | sqlx::Error::WorkerCrashed => true,
        sqlx::Error::Database(db_err) => db_err
            .code()
            .map(|c| c.starts_with("08") || c == "57P01" || c == "57P02" || c == "57P03")
            .unwrap_or(false),
        _ => false,
    }
}

/// Retries an idempotent database operation once after a transient connection error.
pub async fn retrying<T, F, Fut>(what: &str, mut work: F) -> Result<T, sqlx::Error>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, sqlx::Error>>,
{
    match work().await {
        Ok(val) => Ok(val),
        Err(err) if is_connection_error(&err) => {
            warn!(operation = what, error = %err, "database connection error; retrying once");
            tokio::time::sleep(Duration::from_millis(RETRY_DELAY_MS)).await;
            work().await
        }
        Err(err) => Err(err),
    }
}

/// Replaces NUL bytes in a JSON value with U+FFFD so Postgres `jsonb` accepts it.
pub fn sanitize_json_nul(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::String(s) => {
            if s.contains('\0') {
                serde_json::Value::String(s.replace('\0', "\u{fffd}"))
            } else {
                serde_json::Value::String(s)
            }
        }
        serde_json::Value::Array(arr) => {
            serde_json::Value::Array(arr.into_iter().map(sanitize_json_nul).collect())
        }
        serde_json::Value::Object(map) => serde_json::Value::Object(
            map.into_iter()
                .map(|(k, v)| (k.replace('\0', "\u{fffd}"), sanitize_json_nul(v)))
                .collect(),
        ),
        other => other,
    }
}
