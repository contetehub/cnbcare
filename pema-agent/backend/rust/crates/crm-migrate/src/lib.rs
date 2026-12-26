//! Postgres bootstrap, idempotent SQL migrations, and installation clinic verification for Pema CRM.
//!
//! Security boundary (`.claude/rules/agent-crm-boundary.md`, L1–L4):
//! - L1: `bootstrap_roles` creates only `be_app` (`NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE
//!   NOBYPASSRLS`), sets its password through a transaction-local GUC (`pema.role_secret`) with
//!   statement logging disabled so the secret never appears in SQL text or server logs, revokes
//!   `CONNECT` (and `TEMPORARY`) on the database from `PUBLIC`, and grants `CONNECT` only to
//!   `be_app`. No agent role, schema, view, or function is created.
//! - L4: `clinic.patient_channel` and `clinic.agent_event` remain CRM tables accessible only to
//!   `be_app`.

use std::str::FromStr;
use std::time::{Duration, Instant};

use sqlx::postgres::{PgConnectOptions, PgConnection, PgPool};
use sqlx::{ConnectOptions, Connection, Postgres, Transaction};
use uuid::Uuid;

/// Default display name for the singleton clinic row when `PEMA_CLINIC_NAME` is unset or empty.
pub const DEFAULT_CLINIC_NAME: &str = "Pema Clinic";

/// Fixed slug of the single clinic installation (matches `pema.core.installation.INSTALLATION_SLUG`).
pub const INSTALLATION_SLUG: &str = "clinic";

/// Default timezone of the clinic installation.
pub const DEFAULT_TIMEZONE: &str = "Asia/Ho_Chi_Minh";

/// Revision identifier for the schema baseline.
pub const REV_0001_BASELINE: &str = "0001_baseline";

/// Revision identifier for `clinic.patient_channel`.
pub const REV_0002_PATIENT_CHANNEL: &str = "0002_patient_channel";

/// Revision identifier for `clinic.agent_event`.
pub const REV_0003_AGENT_EVENT: &str = "0003_agent_event";

/// Revision identifier for the native hub tables.
pub const REV_0004_NATIVE_HUB: &str = "0004_native_hub";

/// Embedded verbatim SQL for `0001_baseline`.
pub const SQL_0001_BASELINE: &str = include_str!("../sql/0001_baseline.sql");

/// Embedded SQL for `0002_patient_channel`.
pub const SQL_0002_PATIENT_CHANNEL: &str = include_str!("../sql/0002_patient_channel.sql");

/// Embedded SQL for `0003_agent_event`.
pub const SQL_0003_AGENT_EVENT: &str = include_str!("../sql/0003_agent_event.sql");

/// Embedded SQL for `0004_native_hub`.
pub const SQL_0004_NATIVE_HUB: &str = include_str!("../sql/0004_native_hub.sql");

/// Deterministic advisory lock key ("pemamigr") to serialize concurrent migration runs.
const MIGRATION_ADVISORY_LOCK_ID: i64 = 0x7065_6d61_6d69_6772;

struct Migration {
    revision: &'static str,
    down_revision: Option<&'static str>,
    sql: &'static str,
}

const MIGRATIONS: &[Migration] = &[
    Migration {
        revision: REV_0001_BASELINE,
        down_revision: None,
        sql: SQL_0001_BASELINE,
    },
    Migration {
        revision: REV_0002_PATIENT_CHANNEL,
        down_revision: Some(REV_0001_BASELINE),
        sql: SQL_0002_PATIENT_CHANNEL,
    },
    Migration {
        revision: REV_0003_AGENT_EVENT,
        down_revision: Some(REV_0002_PATIENT_CHANNEL),
        sql: SQL_0003_AGENT_EVENT,
    },
    Migration {
        revision: REV_0004_NATIVE_HUB,
        down_revision: Some(REV_0003_AGENT_EVENT),
        sql: SQL_0004_NATIVE_HUB,
    },
];

/// Errors returned by database readiness, role bootstrapping, migration, and installation checks.
#[derive(Debug, thiserror::Error)]
pub enum MigrateError {
    /// The provided Postgres connection string is empty, malformed, or uses an unsupported scheme.
    /// Never includes the raw URL so embedded credentials cannot leak into logs.
    #[error("invalid postgres database URL: {0}")]
    InvalidDatabaseUrl(String),

    /// Postgres did not accept connections before `wait_secs` elapsed.
    #[error("postgres not reachable within {wait_secs}s: {source}")]
    PostgresUnreachable {
        wait_secs: u64,
        #[source]
        source: sqlx::Error,
    },

    /// A database query or connection error occurred.
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),

    /// An embedded migration failed while executing.
    #[error("migration {revision} failed: {source}")]
    MigrationFailed {
        revision: &'static str,
        #[source]
        source: sqlx::Error,
    },

    /// `public.alembic_version` contains a revision unknown to this binary (fail-closed).
    #[error("unknown revision in public.alembic_version: {0}")]
    UnknownRevision(String),

    /// `clinic.clinic` does not hold exactly one row (one installation = one clinic; fail-closed).
    #[error("clinic.clinic holds {count} row(s), expected exactly 1 (one system = one clinic)")]
    ClinicRowCount { count: usize },

    /// `PEMA_CLINIC_ID` does not match the installed clinic row in `clinic.clinic` (fail-closed).
    #[error("PEMA_CLINIC_ID differs from the id of the installed clinic; refusing to continue")]
    InstallationClinicMismatch { expected: Uuid, actual: Uuid },
}

/// Normalize SQLAlchemy-style Postgres URLs (e.g. `postgresql+psycopg://`) into `postgres://`.
///
/// Validates URL syntax without embedding the raw URL (or any credentials) in error messages.
pub fn normalize_postgres_url(db_url: &str) -> Result<String, MigrateError> {
    let trimmed = db_url.trim();
    if trimmed.is_empty() {
        return Err(MigrateError::InvalidDatabaseUrl(
            "database URL must not be empty".to_string(),
        ));
    }

    let normalized = if let Some(rest) = trimmed.strip_prefix("postgresql+psycopg://") {
        format!("postgres://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("postgresql+asyncpg://") {
        format!("postgres://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("postgres+psycopg://") {
        format!("postgres://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("postgresql://") {
        format!("postgres://{rest}")
    } else if trimmed.starts_with("postgres://") {
        trimmed.to_string()
    } else {
        return Err(MigrateError::InvalidDatabaseUrl(
            "database URL must use postgres://, postgresql://, or postgresql+psycopg:// scheme"
                .to_string(),
        ));
    };

    let parsed = url::Url::parse(&normalized)
        .map_err(|_| MigrateError::InvalidDatabaseUrl("malformed database URL".to_string()))?;
    if parsed.scheme() != "postgres" {
        return Err(MigrateError::InvalidDatabaseUrl(
            "database URL scheme must be postgres".to_string(),
        ));
    }

    Ok(normalized)
}

fn connect_options_from_url(db_url: &str) -> Result<PgConnectOptions, MigrateError> {
    let normalized = normalize_postgres_url(db_url)?;
    let opts = PgConnectOptions::from_str(&normalized)
        .map_err(|_| MigrateError::InvalidDatabaseUrl("malformed postgres URL".to_string()))?
        .disable_statement_logging();
    Ok(opts)
}

/// Poll Postgres until a connection succeeds or `wait_secs` elapses (matching `migrate.sh`).
pub async fn wait_for_postgres(db_url: &str, wait_secs: u64) -> Result<(), MigrateError> {
    let connect_opts = connect_options_from_url(db_url)?;
    let deadline = Instant::now() + Duration::from_secs(wait_secs);

    tracing::info!(wait_secs, "waiting for Postgres");

    loop {
        let attempt = tokio::time::timeout(
            Duration::from_secs(3),
            PgConnection::connect_with(&connect_opts),
        )
        .await;

        let err = match attempt {
            Ok(Ok(conn)) => {
                let _ = conn.close().await;
                tracing::info!("Postgres is reachable");
                return Ok(());
            }
            Ok(Err(e)) => e,
            Err(_) => sqlx::Error::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "postgres connect timed out",
            )),
        };

        let now = Instant::now();
        if now >= deadline {
            return Err(MigrateError::PostgresUnreachable {
                wait_secs,
                source: err,
            });
        }

        let remaining = deadline.saturating_duration_since(now);
        let sleep_for = remaining.min(Duration::from_secs(2));
        tracing::debug!(
            retry_in_ms = sleep_for.as_millis() as u64,
            "Postgres not ready yet; retrying"
        );
        tokio::time::sleep(sleep_for).await;
    }
}

/// Create or refresh the runtime role `be_app` and enforce L1 database-level privileges.
///
/// - Creates `be_app` with `NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS` if missing.
/// - When `be_app_password` is `Some(pw)` and non-empty, passes the secret via parameterized
///   `SELECT set_config('pema.role_secret', $1, true)` inside a transaction, runs
///   `ALTER ROLE be_app LOGIN PASSWORD %L` reading `current_setting('pema.role_secret')`, and
///   immediately resets `pema.role_secret` to `''`. Statement logging is disabled on the
///   connection and server-side statement logging is suppressed when privileges permit (L1).
/// - Executes `REVOKE CONNECT ON DATABASE ... FROM PUBLIC`,
///   `GRANT CONNECT ON DATABASE ... TO be_app`, and
///   `REVOKE TEMPORARY ON DATABASE ... FROM PUBLIC` (skipping `insufficient_privilege` on
///   `REVOKE TEMPORARY`, matching `0001_baseline.py`).
pub async fn bootstrap_roles(
    db_url: &str,
    be_app_password: Option<&str>,
) -> Result<(), MigrateError> {
    let connect_opts = connect_options_from_url(db_url)?;
    let mut conn = PgConnection::connect_with(&connect_opts).await?;
    let mut tx = conn.begin().await?;

    // Best-effort server-side log suppression (succeeds for superuser; ignored if non-superuser).
    sqlx::raw_sql(
        r#"
        DO $$
        BEGIN
            PERFORM set_config('log_statement', 'none', true);
            PERFORM set_config('log_min_duration_statement', '-1', true);
            PERFORM set_config('log_min_error_statement', 'panic', true);
        EXCEPTION WHEN insufficient_privilege THEN
            NULL;
        END $$
        "#,
    )
    .execute(&mut *tx)
    .await?;

    ensure_be_app_role_nologin(&mut tx).await?;

    if let Some(secret) = be_app_password.filter(|s| !s.is_empty()) {
        // Transfer the password only via bound parameter into a transaction-local GUC so it never
        // appears inside SQL text or server logs (L1).
        sqlx::query("SELECT set_config('pema.role_secret', $1, true)")
            .bind(secret)
            .execute(&mut *tx)
            .await?;

        let alter_res = sqlx::raw_sql(
            r#"
            DO $$
            BEGIN
                EXECUTE format(
                    'ALTER ROLE be_app LOGIN PASSWORD %L',
                    current_setting('pema.role_secret')
                );
            END $$
            "#,
        )
        .execute(&mut *tx)
        .await;

        match alter_res {
            Ok(_) => {
                sqlx::query("SELECT set_config('pema.role_secret', '', true)")
                    .execute(&mut *tx)
                    .await?;
            }
            Err(err) => {
                let _ = tx.rollback().await;
                return Err(MigrateError::Database(err));
            }
        }
    }

    // L1: no other role may connect to the clinic database; only be_app receives CONNECT.
    sqlx::raw_sql(
        r#"
        DO $$
        BEGIN
            EXECUTE format('REVOKE CONNECT ON DATABASE %I FROM PUBLIC', current_database());
        END $$
        "#,
    )
    .execute(&mut *tx)
    .await?;

    sqlx::raw_sql(
        r#"
        DO $$
        BEGIN
            EXECUTE format('GRANT CONNECT ON DATABASE %I TO be_app', current_database());
        END $$
        "#,
    )
    .execute(&mut *tx)
    .await?;

    revoke_temporary_public(&mut tx).await?;

    tx.commit().await?;
    let _ = conn.close().await;

    tracing::info!("bootstrap_roles completed for role be_app");
    Ok(())
}

async fn ensure_be_app_role_nologin(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(
        r#"
        DO $$
        BEGIN
            IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'be_app') THEN
                CREATE ROLE be_app NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS;
            END IF;
        END $$
        "#,
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn revoke_temporary_public(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(
        r#"
        DO $$
        BEGIN
            EXECUTE format('REVOKE TEMPORARY ON DATABASE %I FROM PUBLIC', current_database());
        EXCEPTION WHEN insufficient_privilege THEN
            RAISE NOTICE 'not the database owner: REVOKE TEMPORARY ... FROM PUBLIC skipped';
        END $$
        "#,
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Apply embedded migrations (`0001_baseline`, `0002_patient_channel`, `0003_agent_event`,
/// `0004_native_hub`) idempotently, ensure the singleton clinic row exists, and verify fail-closed that
/// `clinic.clinic` contains exactly one row (matching `clinic_id` if provided).
///
/// Returns `(installed_clinic_id, installed_clinic_name)`.
pub async fn run_migrations(
    db_url: &str,
    clinic_name: Option<&str>,
    clinic_id: Option<Uuid>,
) -> Result<(Uuid, String), MigrateError> {
    let connect_opts = connect_options_from_url(db_url)?;
    let mut conn = PgConnection::connect_with(&connect_opts).await?;
    let mut tx = conn.begin().await?;

    // Serialize concurrent migrators within the database.
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(MIGRATION_ADVISORY_LOCK_ID)
        .execute(&mut *tx)
        .await?;

    // Create Alembic-compatible version tracking table if absent.
    sqlx::raw_sql(
        r#"
        CREATE TABLE IF NOT EXISTS public.alembic_version (
            version_num VARCHAR(32) NOT NULL,
            CONSTRAINT alembic_version_pkc PRIMARY KEY (version_num)
        )
        "#,
    )
    .execute(&mut *tx)
    .await?;

    let mut applied_versions: Vec<String> = sqlx::query_scalar(
        "SELECT version_num FROM public.alembic_version ORDER BY version_num",
    )
    .fetch_all(&mut *tx)
    .await?;

    // Preserve seamless upgrade compatibility with databases previously migrated by Python
    // Alembic (which used `public.alembic_version_pema`).
    if applied_versions.is_empty() {
        let legacy_table_exists: bool = sqlx::query_scalar(
            "SELECT to_regclass('public.alembic_version_pema') IS NOT NULL",
        )
        .fetch_one(&mut *tx)
        .await?;

        if legacy_table_exists {
            let legacy_versions: Vec<String> = sqlx::query_scalar(
                "SELECT version_num FROM public.alembic_version_pema ORDER BY version_num",
            )
            .fetch_all(&mut *tx)
            .await?;

            for ver in &legacy_versions {
                sqlx::query(
                    "INSERT INTO public.alembic_version (version_num) VALUES ($1) ON CONFLICT DO NOTHING",
                )
                .bind(ver)
                .execute(&mut *tx)
                .await?;
            }
            applied_versions = legacy_versions;
        }
    }

    let mut highest_applied: Option<usize> = None;
    for ver in &applied_versions {
        match MIGRATIONS.iter().position(|m| m.revision == ver) {
            Some(idx) => {
                highest_applied = Some(match highest_applied {
                    Some(prev) => prev.max(idx),
                    None => idx,
                });
            }
            None => return Err(MigrateError::UnknownRevision(ver.clone())),
        }
    }

    for (idx, migration) in MIGRATIONS.iter().enumerate() {
        if let Some(high) = highest_applied {
            if idx <= high {
                tracing::debug!(revision = migration.revision, "migration already applied");
                continue;
            }
        }

        tracing::info!(revision = migration.revision, "applying migration");

        if migration.revision == REV_0001_BASELINE {
            // Ensure role `be_app` exists before `0001_baseline.sql` issues `GRANT ... TO be_app`
            // (matches `0001_baseline.py` when `PEMA_SKIP_ROLE_BOOTSTRAP=true`).
            ensure_be_app_role_nologin(&mut tx).await.map_err(|source| {
                MigrateError::MigrationFailed {
                    revision: migration.revision,
                    source,
                }
            })?;
        }

        sqlx::raw_sql(migration.sql)
            .execute(&mut *tx)
            .await
            .map_err(|source| MigrateError::MigrationFailed {
                revision: migration.revision,
                source,
            })?;

        if migration.revision == REV_0001_BASELINE {
            revoke_temporary_public(&mut tx).await.map_err(|source| {
                MigrateError::MigrationFailed {
                    revision: migration.revision,
                    source,
                }
            })?;
        }

        if let Some(down_rev) = migration.down_revision {
            let updated = sqlx::query(
                "UPDATE public.alembic_version SET version_num = $1 WHERE version_num = $2",
            )
            .bind(migration.revision)
            .bind(down_rev)
            .execute(&mut *tx)
            .await
            .map_err(|source| MigrateError::MigrationFailed {
                revision: migration.revision,
                source,
            })?;

            if updated.rows_affected() == 0 {
                sqlx::query(
                    "INSERT INTO public.alembic_version (version_num) VALUES ($1) ON CONFLICT DO NOTHING",
                )
                .bind(migration.revision)
                .execute(&mut *tx)
                .await
                .map_err(|source| MigrateError::MigrationFailed {
                    revision: migration.revision,
                    source,
                })?;
            }
        } else {
            sqlx::query(
                "INSERT INTO public.alembic_version (version_num) VALUES ($1) ON CONFLICT DO NOTHING",
            )
            .bind(migration.revision)
            .execute(&mut *tx)
            .await
            .map_err(|source| MigrateError::MigrationFailed {
                revision: migration.revision,
                source,
            })?;
        }
    }

    // Pre-check existing clinic rows so any mismatch returns a typed error before ensure_clinic.
    let existing_rows: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, name FROM clinic.clinic ORDER BY created_at, id")
            .fetch_all(&mut *tx)
            .await?;

    if existing_rows.len() > 1 {
        return Err(MigrateError::ClinicRowCount {
            count: existing_rows.len(),
        });
    }
    if let (Some(expected), Some((actual, _))) = (clinic_id, existing_rows.first()) {
        if *actual != expected {
            return Err(MigrateError::InstallationClinicMismatch {
                expected,
                actual: *actual,
            });
        }
    }

    let wanted_name = clinic_name.map(str::trim).filter(|s| !s.is_empty());
    let effective_name = wanted_name.unwrap_or(DEFAULT_CLINIC_NAME);

    let ensured_id: Uuid = sqlx::query_scalar(
        "SELECT clinic.ensure_clinic($1, 'clinic', 'Asia/Ho_Chi_Minh', $2::uuid)",
    )
    .bind(effective_name)
    .bind(clinic_id)
    .fetch_one(&mut *tx)
    .await?;

    // Fail-closed post-check: `clinic.clinic` MUST contain exactly one row.
    let rows: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, name FROM clinic.clinic ORDER BY created_at, id")
            .fetch_all(&mut *tx)
            .await?;

    if rows.len() != 1 {
        return Err(MigrateError::ClinicRowCount { count: rows.len() });
    }

    let (installed_id, installed_name) = rows.into_iter().next().ok_or(MigrateError::ClinicRowCount {
        count: 0,
    })?;

    if installed_id != ensured_id {
        return Err(MigrateError::InstallationClinicMismatch {
            expected: ensured_id,
            actual: installed_id,
        });
    }

    if let Some(expected) = clinic_id {
        if installed_id != expected {
            return Err(MigrateError::InstallationClinicMismatch {
                expected,
                actual: installed_id,
            });
        }
    }

    if let Some(requested_name) = wanted_name {
        if requested_name != installed_name {
            tracing::info!(
                installed_name = %installed_name,
                "PEMA_CLINIC_NAME differs from the installed name; the installed clinic is never renamed"
            );
        }
    }

    tx.commit().await?;
    let _ = conn.close().await;

    tracing::info!(
        clinic_id = %installed_id,
        clinic_name = %installed_name,
        "migrations complete; verified single clinic row"
    );
    Ok((installed_id, installed_name))
}

/// Read the singleton installation clinic id directly from Postgres via `ctx.the_clinic_id()`.
///
/// Safe for both the owner/migration role and the runtime `be_app` role. Fails closed if no
/// clinic row has been installed yet.
pub async fn read_installation_clinic_id(pool: &PgPool) -> Result<Uuid, MigrateError> {
    let clinic_id: Uuid = sqlx::query_scalar("SELECT ctx.the_clinic_id()")
        .fetch_one(pool)
        .await?;
    Ok(clinic_id)
}

/// Resolve the installation's singleton clinic id (matching `pema.core.db.get_installation_clinic_id`).
///
/// - When `verify` is `true` and `expected_id` is `Some(expected)`, queries `ctx.the_clinic_id()`
///   and returns `MigrateError::InstallationClinicMismatch` if the database holds a different id.
/// - When `verify` is `false` and `expected_id` is `Some(expected)`, returns `expected` directly.
/// - When `expected_id` is `None`, queries `ctx.the_clinic_id()` (failing closed if no clinic is
///   installed).
pub async fn get_installation_clinic_id(
    pool: &PgPool,
    expected_id: Option<Uuid>,
    verify: bool,
) -> Result<Uuid, MigrateError> {
    match (expected_id, verify) {
        (Some(expected), true) => {
            let stored = read_installation_clinic_id(pool).await?;
            if stored != expected {
                return Err(MigrateError::InstallationClinicMismatch {
                    expected,
                    actual: stored,
                });
            }
            Ok(stored)
        }
        (Some(expected), false) => Ok(expected),
        (None, _) => read_installation_clinic_id(pool).await,
    }
}
