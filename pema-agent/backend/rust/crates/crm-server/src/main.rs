//! Binary entrypoint for the Pema CRM server and operations CLI (`pema-crm`).
//!
//! Composition root wiring `crm-auth-http`, `crm-live`, `crm-db-core`, `crm-rules-data`,
//! `crm-migrate`, and all CRM feature routers under strict L1–L5 boundary invariants.

mod cli;
mod router;
mod runtime;

use std::env;
use std::process::ExitCode;

use clap::Parser;
use tracing_subscriber::EnvFilter;

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        let level = env::var("PEMA_LOG_LEVEL")
            .ok()
            .map(|v| v.trim().to_ascii_lowercase())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "info".to_string());
        let spec = format!("{level},sqlx::query=warn,hyper=warn,reqwest=warn");
        EnvFilter::try_new(spec)
            .unwrap_or_else(|_| EnvFilter::new("info,sqlx::query=warn,hyper=warn,reqwest=warn"))
    });

    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(false)
        .try_init();
}

#[tokio::main]
async fn main() -> ExitCode {
    init_tracing();

    let parsed = cli::Cli::parse();
    let code = cli::run(parsed).await;
    ExitCode::from(code)
}
