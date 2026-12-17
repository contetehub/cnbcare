//! Async Postgres connection pool and single-tenant installation handle (`ClinicDb`).
//!
//! 1:1 Rust port of `pema/core/db.py`.

use std::fmt;
use std::str::FromStr;

use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::installation::set_installation_clinic_id;
use crm_contracts::Settings;
use crm_migrate::MigrateError;
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};
use sqlx::{ConnectOptions, Postgres, Transaction};
use uuid::Uuid;

use crate::common::map_db_err;

/// Handle to the clinic PostgreSQL database (`be_app` role) bound to the single installation clinic.
#[derive(Clone)]
pub struct ClinicDb {
    pool: PgPool,
    clinic_id: Uuid,
}

impl fmt::Debug for ClinicDb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClinicDb")
            .field("clinic_id", &self.clinic_id)
            .finish_non_exhaustive()
    }
}

impl ClinicDb {
    /// Wrap an existing `PgPool` with the resolved installation `clinic_id`.
    pub fn new(pool: PgPool, clinic_id: Uuid) -> Self {
        Self { pool, clinic_id }
    }

    /// Connect to Postgres using `settings.database_url`, verify/load the singleton installation
    /// clinic id via `crm_migrate::get_installation_clinic_id`, and store it globally in
    /// `crm_contracts::installation::set_installation_clinic_id`.
    pub async fn connect(
        settings: &Settings,
        max_connections: u32,
        verify: bool,
    ) -> DomainResult<Self> {
        let normalized = crm_migrate::normalize_postgres_url(&settings.database_url).map_err(
            |err| {
                tracing::error!(error = %err, "invalid clinic database URL configuration");
                DomainError::internal("Cấu hình kết nối cơ sở dữ liệu không hợp lệ.")
            },
        )?;

        let connect_opts = PgConnectOptions::from_str(&normalized)
            .map_err(|_| {
                tracing::error!("failed to parse normalized postgres connect options");
                DomainError::internal("Cấu hình kết nối cơ sở dữ liệu không hợp lệ.")
            })?
            .disable_statement_logging();

        let pool = PgPoolOptions::new()
            .max_connections(max_connections.max(1))
            .connect_with(connect_opts)
            .await
            .map_err(map_db_err)?;

        let clinic_id =
            match crm_migrate::get_installation_clinic_id(&pool, settings.clinic_id, verify).await {
                Ok(id) => id,
                Err(err) => {
                    pool.close().await;
                    return Err(map_migrate_err(err));
                }
            };

        set_installation_clinic_id(clinic_id);
        Ok(Self { pool, clinic_id })
    }

    /// Underlying `sqlx::PgPool`.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Fixed clinic id of this single-tenant installation.
    pub fn clinic_id(&self) -> Uuid {
        self.clinic_id
    }

    /// Begin a new PostgreSQL transaction for one unit of work.
    pub async fn begin(&self) -> DomainResult<Transaction<'_, Postgres>> {
        self.pool.begin().await.map_err(map_db_err)
    }

    /// Close all connections in the pool.
    pub async fn close(&self) {
        self.pool.close().await;
    }
}

fn map_migrate_err(err: MigrateError) -> DomainError {
    match err {
        MigrateError::Database(db_err) => map_db_err(db_err),
        MigrateError::InstallationClinicMismatch { .. } => {
            tracing::error!("PEMA_CLINIC_ID differs from installed clinic.clinic row");
            DomainError::internal("Mã phòng khám cài đặt không khớp với cơ sở dữ liệu.")
        }
        MigrateError::ClinicRowCount { count } => {
            tracing::error!(count, "clinic.clinic row count invalid");
            DomainError::internal("Dữ liệu phòng khám cài đặt không hợp lệ.")
        }
        MigrateError::InvalidDatabaseUrl(reason) => {
            tracing::error!(%reason, "invalid database URL");
            DomainError::internal("Cấu hình kết nối cơ sở dữ liệu không hợp lệ.")
        }
        MigrateError::PostgresUnreachable { wait_secs, .. } => {
            tracing::error!(wait_secs, "postgres unreachable");
            DomainError::internal("Không thể kết nối tới cơ sở dữ liệu.")
        }
        MigrateError::MigrationFailed { revision, .. } => {
            tracing::error!(revision, "migration failed");
            DomainError::internal("Lỗi khởi tạo lược đồ cơ sở dữ liệu.")
        }
        MigrateError::UnknownRevision(rev) => {
            tracing::error!(revision = %rev, "unknown alembic revision");
            DomainError::internal("Phiên bản lược đồ cơ sở dữ liệu không tương thích.")
        }
    }
}
