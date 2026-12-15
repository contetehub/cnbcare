//! Binary entrypoint for the pure-Rust Contete Agent Gateway & CLI (`agent`).

mod assembly;
mod cli;
mod gateway;
mod runtime;
mod uri_norm;

use std::process::ExitCode;

use clap::Parser;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> ExitCode {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,sqlx::query=warn,hyper=warn,reqwest=warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();

    let parsed = cli::Cli::parse();
    let code = cli::run(parsed).await;
    ExitCode::from(code.clamp(0, 255) as u8)
}
