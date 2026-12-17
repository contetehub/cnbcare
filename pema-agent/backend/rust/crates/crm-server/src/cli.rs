//! Command-line interface for the `pema-crm` binary.
//!
//! Exposes all 7 operational commands required by the Dockerfile, Docker Compose stack,
//! and host scripts:
//! - `serve [--host 0.0.0.0] [--port 8000]`
//! - `migrate [--wait-seconds 60] [--skip-role-bootstrap]`
//! - `bootstrap-roles [--wait-seconds 60]`
//! - `seed-demo [--today YYYY-MM-DD]`
//! - `catalog import <source> [--source-name ...] [--source-sha256 ...]`
//! - `retention [--dry-run]`
//! - `healthcheck [--url http://127.0.0.1:8000/healthz] [--timeout-secs 4]`

use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use chrono::NaiveDate;
use clap::{Args, Parser, Subcommand};

use crm_contracts::{ActionContext, ActionSource, ActorType, Settings};
use crm_db_core::ClinicDb;
use crm_rules_data::retention::{policy_from_settings, RetentionRunner, Scope};
use crm_rules_data::seed::seed_demo_from_env;

use crate::runtime;

const DEFAULT_HOST: &str = "0.0.0.0";
const DEFAULT_PORT: u16 = 8000;
const DEFAULT_MIGRATE_WAIT_SECS: u64 = 60;
const DEFAULT_HEALTHCHECK_URL: &str = "http://127.0.0.1:8000/healthz";
const DEFAULT_HEALTHCHECK_TIMEOUT_SECS: u64 = 4;
const SHA256_HEX_LEN: usize = 64;

#[derive(Debug, Parser)]
#[command(
    name = "pema-crm",
    version,
    about = "Pema Clinic CRM backend server and operations CLI."
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Start the CRM HTTP API server and background loops.
    Serve(ServeArgs),
    /// Wait for Postgres, bootstrap runtime role `be_app` (unless skipped), apply embedded SQL
    /// migrations, and verify the singleton installation clinic row.
    Migrate(MigrateArgs),
    /// Create or refresh the runtime Postgres role `be_app` and enforce L1 database privileges.
    BootstrapRoles(BootstrapRolesArgs),
    /// Seed synthetic demo clinic data idempotently (reads `PEMA_SEED_*` from env).
    SeedDemo(SeedDemoArgs),
    /// Manage the clinic product catalog (`clinic.product`).
    Catalog(CatalogArgs),
    /// Delete clinic data older than its `PEMA_RETENTION_*` period (one pass, scope `clinic`).
    Retention(RetentionArgs),
    /// Check HTTP 2xx health of a running `pema-crm` instance (Docker HEALTHCHECK helper).
    Healthcheck(HealthcheckArgs),
}

#[derive(Debug, Args)]
pub struct ServeArgs {
    /// Bind address for the HTTP listener.
    #[arg(long, default_value = DEFAULT_HOST)]
    pub host: String,
    /// TCP port for the HTTP listener.
    #[arg(long, default_value_t = DEFAULT_PORT)]
    pub port: u16,
}

#[derive(Debug, Args)]
pub struct MigrateArgs {
    /// Seconds to wait for Postgres before failing (defaults to `PEMA_MIGRATE_WAIT_SECONDS` or 60).
    #[arg(long)]
    pub wait_seconds: Option<u64>,
    /// Skip role bootstrapping (also enabled when `PEMA_SKIP_ROLE_BOOTSTRAP=true`).
    #[arg(long, default_value_t = false)]
    pub skip_role_bootstrap: bool,
}

#[derive(Debug, Args)]
pub struct BootstrapRolesArgs {
    /// Seconds to wait for Postgres before failing (defaults to `PEMA_MIGRATE_WAIT_SECONDS` or 60).
    #[arg(long)]
    pub wait_seconds: Option<u64>,
}

#[derive(Debug, Args)]
pub struct SeedDemoArgs {
    /// Optional reference clinic date (`YYYY-MM-DD`; defaults to the prototype demo date).
    #[arg(long)]
    pub today: Option<NaiveDate>,
}

#[derive(Debug, Args)]
pub struct CatalogArgs {
    #[command(subcommand)]
    pub action: CatalogCommand,
}

#[derive(Debug, Subcommand)]
pub enum CatalogCommand {
    /// Load `product-catalog.json` into `clinic.product` (idempotent).
    Import(CatalogImportArgs),
}

#[derive(Debug, Args)]
pub struct CatalogImportArgs {
    /// Path to `product-catalog.json`.
    pub source: PathBuf,
    /// Override name stored in `clinic.catalog_import` (defaults to the file name).
    #[arg(long)]
    pub source_name: Option<String>,
    /// SHA-256 (64 hex chars) of the Excel source file the JSON came from.
    #[arg(long)]
    pub source_sha256: Option<String>,
}

#[derive(Debug, Args)]
pub struct RetentionArgs {
    /// Count what would be deleted without deleting any rows or writing an audit row.
    #[arg(long, default_value_t = false)]
    pub dry_run: bool,
}

#[derive(Debug, Args)]
pub struct HealthcheckArgs {
    /// Health endpoint URL to probe.
    #[arg(long, default_value = DEFAULT_HEALTHCHECK_URL)]
    pub url: String,
    /// Request timeout in seconds.
    #[arg(long, default_value_t = DEFAULT_HEALTHCHECK_TIMEOUT_SECS)]
    pub timeout_secs: u64,
}

/// Dispatch the parsed CLI command and return a POSIX exit code (`0` = success).
pub async fn run(cli: Cli) -> u8 {
    match cli.command {
        Commands::Serve(args) => cmd_serve(args).await,
        Commands::Migrate(args) => cmd_migrate(args).await,
        Commands::BootstrapRoles(args) => cmd_bootstrap_roles(args).await,
        Commands::SeedDemo(args) => cmd_seed_demo(args).await,
        Commands::Catalog(args) => match args.action {
            CatalogCommand::Import(import_args) => cmd_catalog_import(import_args).await,
        },
        Commands::Retention(args) => cmd_retention(args).await,
        Commands::Healthcheck(args) => cmd_healthcheck(args).await,
    }
}

async fn cmd_serve(args: ServeArgs) -> u8 {
    match runtime::serve(&args.host, args.port).await {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("pema-crm serve failed: {err:#}");
            1
        }
    }
}

async fn cmd_migrate(args: MigrateArgs) -> u8 {
    let settings = match Settings::from_env() {
        Ok(s) => s,
        Err(err) => {
            eprintln!("Configuration error: {err}");
            return 1;
        }
    };

    let wait_secs = resolve_wait_seconds(args.wait_seconds);
    let skip_bootstrap = args.skip_role_bootstrap || env_flag("PEMA_SKIP_ROLE_BOOTSTRAP");
    let be_app_password = env_non_empty("PEMA_BE_APP_PASSWORD");

    if let Err(err) =
        crm_migrate::wait_for_postgres(&settings.migration_database_url, wait_secs).await
    {
        eprintln!("Migration failed: {err}");
        return 1;
    }

    if !skip_bootstrap {
        if let Err(err) = crm_migrate::bootstrap_roles(
            &settings.migration_database_url,
            be_app_password.as_deref(),
        )
        .await
        {
            eprintln!("Role bootstrap failed: {err}");
            return 1;
        }
    } else {
        tracing::info!("skipping role bootstrap (PEMA_SKIP_ROLE_BOOTSTRAP enabled)");
    }

    match crm_migrate::run_migrations(
        &settings.migration_database_url,
        Some(settings.clinic_name.as_str()),
        settings.clinic_id,
    )
    .await
    {
        Ok((clinic_id, clinic_name)) => {
            println!("Migrations complete: clinic_id={clinic_id} clinic_name={clinic_name}");
            0
        }
        Err(err) => {
            eprintln!("Migration failed: {err}");
            1
        }
    }
}

async fn cmd_bootstrap_roles(args: BootstrapRolesArgs) -> u8 {
    let settings = match Settings::from_env() {
        Ok(s) => s,
        Err(err) => {
            eprintln!("Configuration error: {err}");
            return 1;
        }
    };

    let wait_secs = resolve_wait_seconds(args.wait_seconds);
    let be_app_password = env_non_empty("PEMA_BE_APP_PASSWORD");

    if let Err(err) =
        crm_migrate::wait_for_postgres(&settings.migration_database_url, wait_secs).await
    {
        eprintln!("Bootstrap roles failed: {err}");
        return 1;
    }

    match crm_migrate::bootstrap_roles(
        &settings.migration_database_url,
        be_app_password.as_deref(),
    )
    .await
    {
        Ok(()) => {
            println!("Role bootstrap complete (be_app).");
            0
        }
        Err(err) => {
            eprintln!("Bootstrap roles failed: {err}");
            1
        }
    }
}

async fn cmd_seed_demo(args: SeedDemoArgs) -> u8 {
    let settings = match Settings::from_env() {
        Ok(s) => s,
        Err(err) => {
            eprintln!("Configuration error: {err}");
            return 1;
        }
    };

    let db = match ClinicDb::connect(&settings, 5, true).await {
        Ok(db) => db,
        Err(err) => {
            eprintln!("Seed demo failed: {err}");
            return 1;
        }
    };

    let outcome = seed_demo_from_env(db.pool(), args.today).await;
    db.close().await;

    match outcome {
        Ok(result) => match serde_json::to_string(&result) {
            Ok(line) => {
                println!("{line}");
                0
            }
            Err(err) => {
                eprintln!("Seed demo succeeded but failed to format output: {err}");
                1
            }
        },
        Err(err) => {
            eprintln!("Seed demo failed: {err}");
            1
        }
    }
}

async fn cmd_catalog_import(args: CatalogImportArgs) -> u8 {
    let digest = args
        .source_sha256
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

    if let Some(ref hex) = digest {
        if hex.len() != SHA256_HEX_LEN || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            eprintln!("--source-sha256 must be 64 hex characters.");
            return 2;
        }
    }

    let raw_text = match fs::read_to_string(&args.source) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("Catalog import failed: {err}");
            return 1;
        }
    };

    let raw_json: serde_json::Value = match serde_json::from_str(&raw_text) {
        Ok(val) => val,
        Err(err) => {
            eprintln!("Catalog import failed: {err}");
            return 1;
        }
    };

    let source_name = args
        .source_name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            args.source
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| args.source.to_string_lossy().into_owned())
        });

    let settings = match Settings::from_env() {
        Ok(s) => s,
        Err(err) => {
            eprintln!("Catalog import failed: {err}");
            return 1;
        }
    };

    let db = match ClinicDb::connect(&settings, 5, true).await {
        Ok(db) => db,
        Err(err) => {
            eprintln!("Catalog import failed: {err}");
            return 1;
        }
    };

    let ctx = ActionContext {
        clinic_id: db.clinic_id(),
        actor_type: ActorType::System,
        actor_user_id: None,
        actor_role: None,
        source: ActionSource::System,
        request_id: Some("catalog-import".to_string()),
        idempotency_key: None,
    };

    let result = crm_feat_orders::import_catalog_json(
        &db,
        &ctx,
        &raw_json,
        &source_name,
        digest.as_deref(),
    )
    .await;
    db.close().await;

    match result {
        Ok(summary) => match serde_json::to_string(&summary) {
            Ok(line) => {
                println!("{line}");
                0
            }
            Err(err) => {
                eprintln!("Catalog import failed: {err}");
                1
            }
        },
        Err(err) => {
            eprintln!("Catalog import failed: {err}");
            1
        }
    }
}

async fn cmd_retention(args: RetentionArgs) -> u8 {
    let settings = match Settings::from_env() {
        Ok(s) => s,
        Err(err) => {
            eprintln!("Configuration error: {err}");
            return 1;
        }
    };

    let db = match ClinicDb::connect(&settings, 3, true).await {
        Ok(db) => db,
        Err(err) => {
            eprintln!("Retention failed: {err}");
            return 1;
        }
    };

    let runner = RetentionRunner::new(db.pool().clone(), policy_from_settings(&settings))
        .with_scopes(vec![Scope::Clinic]);
    let reports = runner.run_all(args.dry_run).await;
    db.close().await;

    let mut any_failed = false;
    for report in &reports {
        println!("{}", report.format_report());
        if !report.failed.is_empty() {
            any_failed = true;
        }
    }

    if any_failed {
        1
    } else {
        0
    }
}

async fn cmd_healthcheck(args: HealthcheckArgs) -> u8 {
    let timeout = Duration::from_secs(args.timeout_secs.max(1));
    let client = match reqwest::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(c) => c,
        Err(err) => {
            eprintln!("Healthcheck client error: {err}");
            return 1;
        }
    };

    match client.get(&args.url).send().await {
        Ok(resp) if resp.status().is_success() => 0,
        Ok(resp) => {
            eprintln!("Healthcheck failed: HTTP {}", resp.status().as_u16());
            1
        }
        Err(err) => {
            eprintln!("Healthcheck failed: {err}");
            1
        }
    }
}

fn resolve_wait_seconds(cli_value: Option<u64>) -> u64 {
    if let Some(secs) = cli_value {
        return secs;
    }
    env::var("PEMA_MIGRATE_WAIT_SECONDS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_MIGRATE_WAIT_SECS)
}

fn env_non_empty(var: &str) -> Option<String> {
    env::var(var)
        .ok()
        .filter(|v| !v.is_empty())
}

fn env_flag(var: &str) -> bool {
    env::var(var)
        .ok()
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "t" | "yes" | "y" | "on"
            )
        })
        .unwrap_or(false)
}
