//! Command-line interface (powered by `clap`):
//! `agent serve`, `agent db {bootstrap-role,migrate,migrate-plugins}`, `agent healthcheck`,
//! `agent model {show,set,clear,test}`, `agent settings {show,set,clear}`,
//! `agent tools {list,enable,disable,reset}`, `agent plugins {list,enable,disable,set,install,uninstall,forget}`,
//! and `agent chat`.

use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use agent_proto::{
    ContextCompactor, MemoryBackend, PluginDbMigrator, PluginStorage, PromptEngine, RunTurnInput,
    SessionData, SessionStore, StepInfo, ToolExecutorPort, TurnInfo, TurnObserver, TurnResult,
    TurnRunnerPort, TurnTrace, DEFAULT_TENANT,
};
use axum::ServiceExt;
use chrono::Utc;
use clap::{Args, Parser, Subcommand};
use core_context::MemoryService;
use core_llm_tools::model_from_settings;
use runtime_cases_plugins::{discover, PluginOrigin};
use runtime_store::{
    apply_baseline_schema, bootstrap_role, ensure_database, load_migration_files_from_dir,
    load_profile, AgentDatabase, ModelAdmin, ModelClientFactory, PostgresPluginDbMigrator,
    ServiceHome, SessionBusyError, PLUGIN_DIR_ENV,
};
use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing::info;
use uuid::Uuid;

use crate::gateway::{build_router, GatewaySettings};
use crate::runtime::{
    find_bundled_plugins_dir, AppRuntime, DATABASE_URL_ENV, MIGRATION_URL_ENV,
};
use crate::uri_norm::NormalizeUriService;

pub const EXIT_CONFIG_ERROR: i32 = 2;
pub const DEFAULT_HOST: &str = "127.0.0.1";
pub const DEFAULT_PORT: u16 = 8088;
pub const DEFAULT_HEALTH_URL: &str = "http://127.0.0.1:8088/health";
pub const PASSWORD_ENV: &str = "AGENT_RT_APP_PASSWORD";
pub const CLI_CHANNEL: &str = "cli";
pub const CLI_USER: &str = "cli-user";
pub const CLI_LOCK_WAIT_S: f64 = 30.0;
pub const RECENT_SESSIONS: i64 = 10;
pub const PREVIEW_CHARS: usize = 120;

const CHAT_HELP: &str = "Commands: /new (start a new session), /sessions (recent sessions), \
/prompt (show what the model gets), /context (context size), /compact (summarise older turns now), \
/memory (saved notes), /trace (timings of the last turn), /exit (quit), /help (this help)\n";

#[derive(Parser, Debug)]
#[command(name = "agent", about = "Pure-Rust CNB Agent Gateway & CLI")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Serve the HTTP & SSE gateway.
    Serve(ServeArgs),
    /// Database administration (`agent_rt` schema, roles, plugin migrations).
    Db {
        #[command(subcommand)]
        command: DbCommand,
    },
    /// Probe the HTTP gateway `/health` endpoint (exit 0 if HTTP 200, else 1).
    Healthcheck(HealthcheckArgs),
    /// Manage stored model settings in PostgreSQL.
    Model {
        #[command(subcommand)]
        command: ModelCommand,
    },
    /// Manage stored agent settings in PostgreSQL.
    Settings {
        #[command(subcommand)]
        command: SettingsCommand,
    },
    /// Switch built-in and plugin tools on or off.
    Tools {
        #[command(subcommand)]
        command: ToolsCommand,
    },
    /// Manage bundled and installed plugins.
    Plugins {
        #[command(subcommand)]
        command: PluginsCommand,
    },
    /// Interactive terminal chat session with an agent.
    Chat(ChatArgs),
}

#[derive(Args, Debug)]
pub struct ServeArgs {
    /// Agent folder (containing `agent.toml`) or path to a TOML profile.
    #[arg(long)]
    pub profile: PathBuf,
    /// Service home directory (`secret.key`, `installed/`, `plugins/`).
    #[arg(long)]
    pub home: Option<PathBuf>,
    /// Bind address (default 127.0.0.1).
    #[arg(long, default_value = DEFAULT_HOST)]
    pub host: String,
    /// Bind port (default 8088).
    #[arg(long, default_value_t = DEFAULT_PORT)]
    pub port: u16,
    /// Use the echo model instead of an external LLM provider.
    #[arg(long)]
    pub fake: bool,
    /// Fixed bearer token granting `chat` scope (>= 32 chars; headless / pure-core mode).
    #[arg(long, env = "AGENT_TOKEN")]
    pub token: Option<String>,
    /// Fixed bearer token granting `chat` + `admin` scopes (>= 32 chars; headless / pure-core mode).
    #[arg(long, env = "AGENT_ADMIN_TOKEN")]
    pub admin_token: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum DbCommand {
    /// Create/update runtime role `agent_rt_app`, ensure database & baseline schema, and grant rights.
    BootstrapRole,
    /// Apply idempotent baseline schema (`agent_rt` 0001..0009 + upgrades).
    Migrate,
    /// Run forward-only SQL migrations of all discovered bundled and installed plugins.
    MigratePlugins {
        /// Service home directory containing `installed/` plugins.
        #[arg(long)]
        home: Option<PathBuf>,
    },
}

#[derive(Args, Debug)]
pub struct HealthcheckArgs {
    /// Gateway health URL (default http://127.0.0.1:8088/health).
    #[arg(long, default_value = DEFAULT_HEALTH_URL)]
    pub url: String,
}

#[derive(Args, Debug)]
pub struct ProfileHomeArgs {
    /// Agent folder (containing `agent.toml`) or path to a TOML profile.
    #[arg(long)]
    pub profile: PathBuf,
    /// Service home directory.
    #[arg(long)]
    pub home: Option<PathBuf>,
}

#[derive(Subcommand, Debug)]
pub enum ModelCommand {
    /// Show effective model settings (API key masked).
    Show(ProfileHomeArgs),
    /// Change stored model settings.
    Set(ModelSetArgs),
    /// Clear stored model settings back to profile defaults.
    Clear(ProfileHomeArgs),
    /// Send a small ping request to verify the effective model.
    Test(ProfileHomeArgs),
}

#[derive(Args, Debug)]
pub struct ModelSetArgs {
    #[arg(long)]
    pub profile: PathBuf,
    #[arg(long)]
    pub home: Option<PathBuf>,
    #[arg(long)]
    pub provider: Option<String>,
    #[arg(long)]
    pub model: Option<String>,
    #[arg(long)]
    pub base_url: Option<String>,
    #[arg(long)]
    pub reasoning: Option<String>,
    #[arg(long)]
    pub dialect: Option<String>,
    #[arg(long)]
    pub window_tokens: Option<i64>,
    /// Read API key from this environment variable.
    #[arg(long)]
    pub api_key_env: Option<String>,
    /// Provide API key directly.
    #[arg(long)]
    pub api_key: Option<String>,
    /// Reset field back to profile default (repeatable).
    #[arg(long)]
    pub clear: Vec<String>,
}

#[derive(Subcommand, Debug)]
pub enum SettingsCommand {
    /// Show effective agent settings.
    Show(ProfileHomeArgs),
    /// Update stored agent settings.
    Set(SettingsSetArgs),
    /// Reset all stored agent settings back to profile defaults.
    Clear(ProfileHomeArgs),
}

#[derive(Args, Debug)]
pub struct SettingsSetArgs {
    #[arg(long)]
    pub profile: PathBuf,
    #[arg(long)]
    pub home: Option<PathBuf>,
    #[arg(long)]
    pub timezone: Option<String>,
    #[arg(long)]
    pub failure_reply: Option<String>,
    #[arg(long)]
    pub persona_file: Option<PathBuf>,
    #[arg(long)]
    pub rules_file: Option<PathBuf>,
    #[arg(long = "variable", value_name = "NAME=VALUE")]
    pub variables: Vec<String>,
    /// Turn memory `on` or `off`.
    #[arg(long)]
    pub memory: Option<String>,
    #[arg(long)]
    pub memory_agent_chars: Option<i32>,
    #[arg(long)]
    pub memory_user_chars: Option<i32>,
    /// Turn cases `on` or `off`.
    #[arg(long)]
    pub cases: Option<String>,
    #[arg(long)]
    pub proactive_per_person_per_day: Option<i32>,
    #[arg(long)]
    pub tokens_per_session_per_day: Option<i64>,
    #[arg(long)]
    pub tokens_per_day: Option<i64>,
    #[arg(long)]
    pub max_steps: Option<i32>,
    #[arg(long)]
    pub max_output_tokens: Option<i32>,
    #[arg(long)]
    pub max_turn_s: Option<f64>,
    #[arg(long)]
    pub max_turn_tokens: Option<i32>,
    #[arg(long)]
    pub stop_after_repeats: Option<i32>,
    #[arg(long)]
    pub error_streak_stop: Option<i32>,
    #[arg(long)]
    pub compact_at: Option<f64>,
    #[arg(long)]
    pub keep_recent_ratio: Option<f64>,
    #[arg(long)]
    pub max_parallel_tools: Option<i32>,
    #[arg(long)]
    pub max_tool_calls_per_step: Option<i32>,
    /// Reset field back to profile default (repeatable).
    #[arg(long)]
    pub clear: Vec<String>,
}

#[derive(Subcommand, Debug)]
pub enum ToolsCommand {
    /// List all core, memory, and plugin tools and their state.
    List(ProfileHomeArgs),
    /// Enable a tool.
    Enable(ToolTargetArgs),
    /// Disable a tool.
    Disable(ToolTargetArgs),
    /// Reset a tool back to its default state.
    Reset(ToolTargetArgs),
}

#[derive(Args, Debug)]
pub struct ToolTargetArgs {
    #[arg(long)]
    pub profile: PathBuf,
    #[arg(long)]
    pub home: Option<PathBuf>,
    pub name: String,
}

#[derive(Subcommand, Debug)]
pub enum PluginsCommand {
    /// List all discovered plugins and their state.
    List(ProfileHomeArgs),
    /// Enable a plugin (optionally applying settings).
    Enable(PluginConfigArgs),
    /// Disable a plugin.
    Disable(PluginNameArgs),
    /// Configure settings of a plugin.
    Set(PluginConfigArgs),
    /// Install a dynamic plugin from a folder, zip file, or git URL.
    Install(PluginInstallArgs),
    /// Uninstall a dynamically installed plugin.
    Uninstall(PluginNameArgs),
    /// Delete stored plugin KV records matching `--prefix`.
    Forget(PluginForgetArgs),
}

#[derive(Args, Debug)]
pub struct PluginNameArgs {
    #[arg(long)]
    pub profile: PathBuf,
    #[arg(long)]
    pub home: Option<PathBuf>,
    pub name: String,
}

#[derive(Args, Debug)]
pub struct PluginConfigArgs {
    #[arg(long)]
    pub profile: PathBuf,
    #[arg(long)]
    pub home: Option<PathBuf>,
    pub name: String,
    #[arg(long = "set", value_name = "KEY=VALUE")]
    pub values: Vec<String>,
    #[arg(long = "unset", value_name = "KEY")]
    pub unset: Vec<String>,
    #[arg(long = "secret", value_name = "KEY=VALUE")]
    pub secrets: Vec<String>,
}

#[derive(Args, Debug)]
pub struct PluginInstallArgs {
    #[arg(long)]
    pub profile: PathBuf,
    #[arg(long)]
    pub home: Option<PathBuf>,
    #[arg(long)]
    pub folder: Option<PathBuf>,
    #[arg(long)]
    pub zip: Option<PathBuf>,
    #[arg(long)]
    pub git: Option<String>,
    #[arg(long = "ref")]
    pub git_ref: Option<String>,
    #[arg(long)]
    pub enable: bool,
}

#[derive(Args, Debug)]
pub struct PluginForgetArgs {
    #[arg(long)]
    pub profile: PathBuf,
    #[arg(long)]
    pub home: Option<PathBuf>,
    pub name: String,
    #[arg(long)]
    pub prefix: String,
}

#[derive(Args, Debug)]
pub struct ChatArgs {
    #[arg(long)]
    pub profile: PathBuf,
    #[arg(long)]
    pub home: Option<PathBuf>,
    #[arg(long)]
    pub fake: bool,
    #[arg(long)]
    pub session: Option<String>,
}

fn resolve_home(home: Option<&Path>) -> PathBuf {
    match home {
        Some(p) => p.to_path_buf(),
        None => ServiceHome::default_home().root,
    }
}

fn require_env(name: &str, hint: &str) -> Result<String, i32> {
    match std::env::var(name) {
        Ok(val) if !val.trim().is_empty() => Ok(val),
        _ => {
            eprintln!("error: set {name}: {hint}");
            Err(EXIT_CONFIG_ERROR)
        }
    }
}

fn print_json(val: &Value) {
    match serde_json::to_string_pretty(val) {
        Ok(s) => println!("{s}"),
        Err(_) => println!("{val}"),
    }
}

pub async fn run(cli: Cli) -> i32 {
    match cli.command {
        Commands::Serve(args) => cmd_serve(args).await,
        Commands::Db { command } => cmd_db(command).await,
        Commands::Healthcheck(args) => cmd_healthcheck(args).await,
        Commands::Model { command } => cmd_model(command).await,
        Commands::Settings { command } => cmd_settings(command).await,
        Commands::Tools { command } => cmd_tools(command).await,
        Commands::Plugins { command } => cmd_plugins(command).await,
        Commands::Chat(args) => cmd_chat(args).await,
    }
}

// ============================================================================
// `agent serve`
// ============================================================================

async fn cmd_serve(args: ServeArgs) -> i32 {
    let clean_tok = |v: Option<String>| v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let gw_settings = GatewaySettings {
        token: clean_tok(args.token),
        admin_token: clean_tok(args.admin_token),
        ..GatewaySettings::default()
    };
    if let Err(err) = gw_settings.validate() {
        eprintln!("error: {err:#}");
        return EXIT_CONFIG_ERROR;
    }

    let db_url = match require_env(DATABASE_URL_ENV, "the agent runtime requires PostgreSQL") {
        Ok(u) => u,
        Err(code) => return code,
    };
    let home = resolve_home(args.home.as_deref());

    let runtime = match AppRuntime::build(&args.profile, &home, &db_url, args.fake).await {
        Ok(rt) => Arc::new(rt),
        Err(err) => {
            eprintln!("error: {err:#}");
            return EXIT_CONFIG_ERROR;
        }
    };

    let local_host = if matches!(args.host.as_str(), "0.0.0.0" | "::" | "") {
        "127.0.0.1"
    } else {
        args.host.as_str()
    };
    let self_url = if local_host.contains(':') {
        format!("http://[{local_host}]:{}", args.port)
    } else {
        format!("http://{local_host}:{}", args.port)
    };
    runtime.plugin_host.set_self_url(self_url);

    if let Err(err) = runtime.start().await {
        eprintln!("error: failed starting runtime: {err:#}");
        runtime.close().await;
        return 1;
    }

    if runtime.plugin_host.contributions().authenticators.is_empty()
        && gw_settings.token.is_none()
        && gw_settings.admin_token.is_none()
    {
        eprintln!("warning: no enabled plugin signs people in and no bearer token is configured: nobody can sign in to the gateway");
    }

    let app = match build_router(Arc::clone(&runtime), gw_settings) {
        Ok(r) => r,
        Err(err) => {
            eprintln!("error: failed building gateway router: {err:#}");
            runtime.close().await;
            return EXIT_CONFIG_ERROR;
        }
    };

    let bind_addr = format!("{}:{}", args.host, args.port);
    let listener = match TcpListener::bind(&bind_addr).await {
        Ok(l) => l,
        Err(err) => {
            eprintln!("error: failed binding {bind_addr}: {err}");
            runtime.close().await;
            return EXIT_CONFIG_ERROR;
        }
    };

    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let sweeper_task = {
        let disp = runtime.dispatcher.clone();
        let rx = shutdown_rx.clone();
        tokio::spawn(async move { disp.run_sweeper(rx).await })
    };
    let hub_task = {
        let hub = Arc::clone(&runtime.channel_hub);
        let rx = shutdown_rx.clone();
        tokio::spawn(async move { hub.run(rx).await })
    };
    let jobs_task = {
        let pm = Arc::clone(&runtime.plugin_manager);
        tokio::spawn(async move { pm.run_jobs_loop().await })
    };
    let cases_task = {
        let ce = Arc::clone(&runtime.cases);
        tokio::spawn(async move { ce.run().await })
    };

    info!(
        agent = %runtime.profile.agent.name,
        addr = %bind_addr,
        fake = args.fake,
        "agent gateway listening"
    );

    let normalized_app = NormalizeUriService::new(app);
    let serve_result = axum::serve(
        listener,
        ServiceExt::<axum::extract::Request>::into_make_service_with_connect_info::<SocketAddr>(
            normalized_app,
        ),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await;

    let _ = shutdown_tx.send(true);
    jobs_task.abort();
    cases_task.abort();
    let _ = tokio::join!(sweeper_task, hub_task, jobs_task, cases_task);

    runtime.close().await;

    if let Err(err) = serve_result {
        eprintln!("error: server exited with error: {err}");
        return 1;
    }
    0
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
    info!("shutdown signal received; draining background tasks");
}

// ============================================================================
// `agent db {bootstrap-role, migrate, migrate-plugins}`
// ============================================================================

async fn cmd_db(command: DbCommand) -> i32 {
    match command {
        DbCommand::BootstrapRole => {
            let url = match require_env(MIGRATION_URL_ENV, "owner PostgreSQL connection URL") {
                Ok(v) => v,
                Err(code) => return code,
            };
            let password = match require_env(PASSWORD_ENV, "password for runtime role agent_rt_app") {
                Ok(v) => v,
                Err(code) => return code,
            };
            match bootstrap_role(&url, &password).await {
                Ok(lines) => {
                    for line in lines {
                        println!("{line}");
                    }
                    0
                }
                Err(err) => {
                    eprintln!("error: {err:#}");
                    EXIT_CONFIG_ERROR
                }
            }
        }
        DbCommand::Migrate => {
            let url = match require_env(MIGRATION_URL_ENV, "owner PostgreSQL connection URL") {
                Ok(v) => v,
                Err(code) => return code,
            };
            match ensure_database(&url).await {
                Ok(lines) => {
                    for line in lines {
                        println!("{line}");
                    }
                }
                Err(err) => {
                    eprintln!("error: {err:#}");
                    return EXIT_CONFIG_ERROR;
                }
            }
            let db = match AgentDatabase::connect_with_size(&url, 2).await {
                Ok(d) => d,
                Err(err) => {
                    eprintln!("error: {err:#}");
                    return EXIT_CONFIG_ERROR;
                }
            };
            let res = apply_baseline_schema(db.pool()).await;
            db.close().await;
            match res {
                Ok(lines) => {
                    for line in lines {
                        println!("{line}");
                    }
                    0
                }
                Err(err) => {
                    eprintln!("error: {err:#}");
                    1
                }
            }
        }
        DbCommand::MigratePlugins { home } => {
            let url = match require_env(MIGRATION_URL_ENV, "owner PostgreSQL connection URL") {
                Ok(v) => v,
                Err(code) => return code,
            };
            let mut roots: Vec<(PluginOrigin, PathBuf)> = Vec::new();
            if let Some(bundled) = find_bundled_plugins_dir(None) {
                roots.push((PluginOrigin::Bundled, bundled));
            }
            let home_path = resolve_home(home.as_deref());
            let installed_dir = ServiceHome::new(&home_path).installed_dir();
            if installed_dir.is_dir() {
                roots.push((PluginOrigin::Installed, installed_dir));
            }
            if let Ok(env_dir) = std::env::var(PLUGIN_DIR_ENV) {
                let p = PathBuf::from(env_dir.trim());
                if p.is_dir() && !roots.iter().any(|(_, existing)| existing == &p) {
                    roots.push((PluginOrigin::Installed, p));
                }
            }

            let discovery = match discover(&roots) {
                Ok(d) => d,
                Err(err) => {
                    eprintln!("error: {err}");
                    return EXIT_CONFIG_ERROR;
                }
            };

            let db = match AgentDatabase::connect_with_size(&url, 2).await {
                Ok(d) => d,
                Err(err) => {
                    eprintln!("error: {err:#}");
                    return EXIT_CONFIG_ERROR;
                }
            };
            let migrator = PostgresPluginDbMigrator::new(db.pool().clone());

            let mut migrated = 0usize;
            for (name, source) in &discovery.plugins {
                let Some(ref mig) = source.manifest.migrations else {
                    continue;
                };
                let dir = source.folder.join(&mig.dir);
                let files = match load_migration_files_from_dir(name, &dir, &mig.prefix) {
                    Ok(f) => f,
                    Err(err) => {
                        eprintln!("error: {err:#}");
                        db.close().await;
                        return EXIT_CONFIG_ERROR;
                    }
                };
                if files.is_empty() {
                    continue;
                }
                if let Err(err) = migrator
                    .apply_plugin_migrations(name, &mig.prefix, &files)
                    .await
                {
                    eprintln!("error: {err:#}");
                    db.close().await;
                    return 1;
                }
                println!("migrated plugin {name} ({} files)", files.len());
                migrated += 1;
            }
            db.close().await;

            if let Ok(password) = std::env::var(PASSWORD_ENV) {
                if !password.trim().is_empty() {
                    if let Err(err) = bootstrap_role(&url, &password).await {
                        eprintln!("error: failed re-granting runtime role permissions: {err:#}");
                        return 1;
                    }
                }
            }

            if migrated == 0 {
                println!("nothing to do");
            }
            0
        }
    }
}

// ============================================================================
// `agent healthcheck`
// ============================================================================

async fn cmd_healthcheck(args: HealthcheckArgs) -> i32 {
    let client = match reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
    {
        Ok(c) => c,
        Err(err) => {
            eprintln!("healthcheck client error: {err}");
            return 1;
        }
    };
    match client.get(&args.url).send().await {
        Ok(resp) if resp.status().as_u16() == 200 => 0,
        Ok(resp) => {
            eprintln!("healthcheck failed: HTTP {}", resp.status().as_u16());
            1
        }
        Err(err) => {
            eprintln!("healthcheck failed: {err}");
            1
        }
    }
}

// ============================================================================
// `agent model {show, set, clear, test}`
// ============================================================================

async fn cmd_model(command: ModelCommand) -> i32 {
    let db_url = match require_env(DATABASE_URL_ENV, "model settings are stored in the database") {
        Ok(u) => u,
        Err(code) => return code,
    };

    let (profile_path, home_opt) = match &command {
        ModelCommand::Show(a) | ModelCommand::Clear(a) | ModelCommand::Test(a) => {
            (&a.profile, a.home.as_deref())
        }
        ModelCommand::Set(a) => (&a.profile, a.home.as_deref()),
    };

    let profile = match load_profile(profile_path) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("error: {err:#}");
            return EXIT_CONFIG_ERROR;
        }
    };
    let home = ServiceHome::new(resolve_home(home_opt));
    let secret_key = match home.secret_key() {
        Ok(k) => Some(k),
        Err(err) => {
            eprintln!("error: {err}");
            return EXIT_CONFIG_ERROR;
        }
    };
    let db = match AgentDatabase::connect_with_size(&db_url, 2).await {
        Ok(d) => d,
        Err(err) => {
            eprintln!("error: {err:#}");
            return EXIT_CONFIG_ERROR;
        }
    };

    let factory: ModelClientFactory = Arc::new(model_from_settings);
    let admin = ModelAdmin::new(
        db.pool().clone(),
        profile,
        DEFAULT_TENANT,
        secret_key,
        factory,
        None,
    );

    let outcome: anyhow::Result<Value> = match command {
        ModelCommand::Show(_) => admin.show().await,
        ModelCommand::Clear(_) => admin.clear().await.map_err(anyhow::Error::from),
        ModelCommand::Test(_) => admin.test().await,
        ModelCommand::Set(args) => {
            let mut changes = Map::new();
            for field in &args.clear {
                changes.insert(field.clone(), Value::Null);
            }
            if let Some(v) = args.provider {
                changes.insert("provider".into(), Value::String(v));
            }
            if let Some(v) = args.model {
                changes.insert("model".into(), Value::String(v));
            }
            if let Some(v) = args.base_url {
                changes.insert("base_url".into(), Value::String(v));
            }
            if let Some(v) = args.reasoning {
                changes.insert("reasoning".into(), Value::String(v));
            }
            if let Some(v) = args.dialect {
                changes.insert("dialect".into(), Value::String(v));
            }
            if let Some(v) = args.window_tokens {
                changes.insert("window_tokens".into(), json!(v));
            }
            if let Some(env_name) = args.api_key_env {
                match std::env::var(&env_name) {
                    Ok(val) => {
                        changes.insert("api_key".into(), Value::String(val));
                    }
                    Err(_) => {
                        db.close().await;
                        eprintln!("error: environment variable {env_name} is not set");
                        return EXIT_CONFIG_ERROR;
                    }
                }
            } else if let Some(key) = args.api_key {
                changes.insert("api_key".into(), Value::String(key));
            }
            admin.update(&changes).await.map_err(anyhow::Error::from)
        }
    };

    db.close().await;

    match outcome {
        Ok(val) => {
            print_json(&val);
            if val.get("ok").and_then(Value::as_bool) == Some(false) {
                1
            } else {
                0
            }
        }
        Err(err) => {
            eprintln!("error: {err:#}");
            1
        }
    }
}

// ============================================================================
// `agent settings {show, set, clear}`
// ============================================================================

async fn cmd_settings(command: SettingsCommand) -> i32 {
    let db_url = match require_env(DATABASE_URL_ENV, "agent settings are stored in the database") {
        Ok(u) => u,
        Err(code) => return code,
    };
    let (profile_path, home_opt) = match &command {
        SettingsCommand::Show(a) | SettingsCommand::Clear(a) => (&a.profile, a.home.as_deref()),
        SettingsCommand::Set(a) => (&a.profile, a.home.as_deref()),
    };
    let home = resolve_home(home_opt);
    let runtime = match AppRuntime::build(profile_path, &home, &db_url, true).await {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("error: {err:#}");
            return EXIT_CONFIG_ERROR;
        }
    };
    if let Err(err) = runtime.start().await {
        eprintln!("error: {err:#}");
        runtime.close().await;
        return 1;
    }

    let res = match command {
        SettingsCommand::Show(_) => runtime.settings.show().await,
        SettingsCommand::Clear(_) => runtime.settings.reset(Some("cli")).await,
        SettingsCommand::Set(args) => match build_settings_patch(args) {
            Ok(changes) => runtime.settings.patch(&changes, Some("cli")).await,
            Err(err) => Err(err),
        },
    };

    runtime.close().await;

    match res {
        Ok(val) => {
            print_json(&val);
            0
        }
        Err(err) => {
            eprintln!("error: {err:#}");
            1
        }
    }
}

fn build_settings_patch(args: SettingsSetArgs) -> anyhow::Result<Map<String, Value>> {
    let mut changes = Map::new();
    for field in &args.clear {
        changes.insert(field.clone(), Value::Null);
    }
    if let Some(v) = args.timezone {
        changes.insert("timezone".into(), Value::String(v));
    }
    if let Some(v) = args.failure_reply {
        changes.insert("failure_reply".into(), Value::String(v));
    }
    if let Some(path) = args.persona_file {
        let text = std::fs::read_to_string(&path)?;
        changes.insert(
            "persona".into(),
            Value::String(text.trim_start_matches('\u{feff}').to_string()),
        );
    }
    if let Some(path) = args.rules_file {
        let text = std::fs::read_to_string(&path)?;
        changes.insert(
            "rules".into(),
            Value::String(text.trim_start_matches('\u{feff}').to_string()),
        );
    }
    if let Some(m) = args.memory {
        match m.as_str() {
            "on" => {
                changes.insert("memory_enabled".into(), Value::Bool(true));
            }
            "off" => {
                changes.insert("memory_enabled".into(), Value::Bool(false));
            }
            other => anyhow::bail!("--memory must be 'on' or 'off', got {other:?}"),
        }
    }
    if let Some(v) = args.memory_agent_chars {
        changes.insert("memory_agent_chars".into(), json!(v));
    }
    if let Some(v) = args.memory_user_chars {
        changes.insert("memory_user_chars".into(), json!(v));
    }
    if let Some(c) = args.cases {
        match c.as_str() {
            "on" => {
                changes.insert("cases_enabled".into(), Value::Bool(true));
            }
            "off" => {
                changes.insert("cases_enabled".into(), Value::Bool(false));
            }
            other => anyhow::bail!("--cases must be 'on' or 'off', got {other:?}"),
        }
    }
    if let Some(v) = args.proactive_per_person_per_day {
        changes.insert("proactive_per_person_per_day".into(), json!(v));
    }
    if let Some(v) = args.tokens_per_session_per_day {
        changes.insert("tokens_per_session_per_day".into(), json!(v));
    }
    if let Some(v) = args.tokens_per_day {
        changes.insert("tokens_per_day".into(), json!(v));
    }
    if let Some(v) = args.max_steps {
        changes.insert("max_steps".into(), json!(v));
    }
    if let Some(v) = args.max_output_tokens {
        changes.insert("max_output_tokens".into(), json!(v));
    }
    if let Some(v) = args.max_turn_s {
        changes.insert("max_turn_s".into(), json!(v));
    }
    if let Some(v) = args.max_turn_tokens {
        changes.insert("max_turn_tokens".into(), json!(v));
    }
    if let Some(v) = args.stop_after_repeats {
        changes.insert("stop_after_repeats".into(), json!(v));
    }
    if let Some(v) = args.error_streak_stop {
        changes.insert("error_streak_stop".into(), json!(v));
    }
    if let Some(v) = args.compact_at {
        changes.insert("compact_at".into(), json!(v));
    }
    if let Some(v) = args.keep_recent_ratio {
        changes.insert("keep_recent_ratio".into(), json!(v));
    }
    if let Some(v) = args.max_parallel_tools {
        changes.insert("max_parallel_tools".into(), json!(v));
    }
    if let Some(v) = args.max_tool_calls_per_step {
        changes.insert("max_tool_calls_per_step".into(), json!(v));
    }
    if !args.variables.is_empty() {
        let mut vars = Map::new();
        for item in args.variables {
            let Some((k, v)) = item.split_once('=') else {
                anyhow::bail!("--variable takes NAME=VALUE, got {item:?}");
            };
            vars.insert(k.to_string(), Value::String(v.to_string()));
        }
        changes.insert("variables".into(), Value::Object(vars));
    }
    Ok(changes)
}

// ============================================================================
// `agent tools {list, enable, disable, reset}`
// ============================================================================

async fn cmd_tools(command: ToolsCommand) -> i32 {
    let db_url = match require_env(DATABASE_URL_ENV, "tool settings are stored in the database") {
        Ok(u) => u,
        Err(code) => return code,
    };
    let (profile_path, home_opt) = match &command {
        ToolsCommand::List(a) => (&a.profile, a.home.as_deref()),
        ToolsCommand::Enable(a) | ToolsCommand::Disable(a) | ToolsCommand::Reset(a) => {
            (&a.profile, a.home.as_deref())
        }
    };
    let home = resolve_home(home_opt);
    let runtime = match AppRuntime::build(profile_path, &home, &db_url, true).await {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("error: {err:#}");
            return EXIT_CONFIG_ERROR;
        }
    };
    if let Err(err) = runtime.start().await {
        eprintln!("error: {err:#}");
        runtime.close().await;
        return 1;
    }

    let plugin_tools: Vec<_> = runtime
        .plugin_host
        .contributions()
        .tools
        .iter()
        .map(|t| t.spec().clone())
        .collect();

    let res = match command {
        ToolsCommand::List(_) => runtime.settings.tools(&plugin_tools).await,
        ToolsCommand::Enable(a) => {
            runtime
                .settings
                .set_tool(&a.name, Some(true), &plugin_tools, Some("cli"))
                .await
        }
        ToolsCommand::Disable(a) => {
            runtime
                .settings
                .set_tool(&a.name, Some(false), &plugin_tools, Some("cli"))
                .await
        }
        ToolsCommand::Reset(a) => {
            runtime
                .settings
                .set_tool(&a.name, None, &plugin_tools, Some("cli"))
                .await
        }
    };

    runtime.close().await;

    match res {
        Ok(val) => {
            print_json(&val);
            0
        }
        Err(err) => {
            eprintln!("error: {err:#}");
            1
        }
    }
}

// ============================================================================
// `agent plugins {list, enable, disable, set, install, uninstall, forget}`
// ============================================================================

async fn cmd_plugins(command: PluginsCommand) -> i32 {
    let db_url = match require_env(DATABASE_URL_ENV, "plugin choices are stored in the database") {
        Ok(u) => u,
        Err(code) => return code,
    };
    let (profile_path, home_opt) = match &command {
        PluginsCommand::List(a) => (&a.profile, a.home.as_deref()),
        PluginsCommand::Enable(a) | PluginsCommand::Set(a) => (&a.profile, a.home.as_deref()),
        PluginsCommand::Disable(a) | PluginsCommand::Uninstall(a) => {
            (&a.profile, a.home.as_deref())
        }
        PluginsCommand::Install(a) => (&a.profile, a.home.as_deref()),
        PluginsCommand::Forget(a) => (&a.profile, a.home.as_deref()),
    };

    let home = resolve_home(home_opt);
    let runtime = match AppRuntime::build(profile_path, &home, &db_url, true).await {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("error: {err:#}");
            return EXIT_CONFIG_ERROR;
        }
    };
    if let Err(err) = runtime.plugin_manager.start().await {
        eprintln!("error: {err:#}");
        runtime.close().await;
        return 1;
    }

    let res: anyhow::Result<Value> = match command {
        PluginsCommand::List(_) => runtime
            .plugin_manager
            .list()
            .await
            .map_err(anyhow::Error::from),
        PluginsCommand::Disable(a) => runtime
            .plugin_manager
            .disable(&a.name)
            .await
            .map_err(anyhow::Error::from),
        PluginsCommand::Uninstall(a) => runtime
            .plugin_manager
            .uninstall(&a.name)
            .await
            .map(|()| json!({ "uninstalled": a.name }))
            .map_err(anyhow::Error::from),
        PluginsCommand::Enable(a) => match parse_plugin_kv(&a) {
            Ok(map) => runtime
                .plugin_manager
                .enable(&a.name, Some(map))
                .await
                .map_err(anyhow::Error::from),
            Err(err) => Err(err),
        },
        PluginsCommand::Set(a) => match parse_plugin_kv(&a) {
            Ok(map) => runtime
                .plugin_manager
                .configure(&a.name, map)
                .await
                .map_err(anyhow::Error::from),
            Err(err) => Err(err),
        },
        PluginsCommand::Install(a) => {
            let count = usize::from(a.folder.is_some())
                + usize::from(a.zip.is_some())
                + usize::from(a.git.is_some());
            if count != 1 {
                Err(anyhow::anyhow!(
                    "specify exactly one of --folder, --zip, or --git"
                ))
            } else if let Some(folder) = a.folder {
                runtime
                    .plugin_manager
                    .install_folder(folder, a.enable)
                    .await
                    .map_err(anyhow::Error::from)
            } else if let Some(zip_path) = a.zip {
                match std::fs::read(&zip_path) {
                    Ok(bytes) => runtime
                        .plugin_manager
                        .install_zip(bytes, a.enable)
                        .await
                        .map_err(anyhow::Error::from),
                    Err(err) => Err(anyhow::Error::from(err)),
                }
            } else if let Some(git_url) = a.git {
                runtime
                    .plugin_manager
                    .install_git(&git_url, a.git_ref.as_deref(), a.enable)
                    .await
                    .map_err(anyhow::Error::from)
            } else {
                unreachable!()
            }
        }
        PluginsCommand::Forget(a) => forget_plugin_records(&runtime, &a.name, &a.prefix).await,
    };

    runtime.close().await;

    match res {
        Ok(val) => {
            print_json(&val);
            if val.get("error").is_some_and(|e| !e.is_null()) {
                1
            } else {
                0
            }
        }
        Err(err) => {
            eprintln!("error: {err:#}");
            1
        }
    }
}

fn parse_plugin_kv(args: &PluginConfigArgs) -> anyhow::Result<Map<String, Value>> {
    let mut map = Map::new();
    for key in &args.unset {
        map.insert(key.clone(), Value::Null);
    }
    for item in &args.values {
        let Some((k, raw)) = item.split_once('=') else {
            anyhow::bail!("--set takes KEY=VALUE, not {item:?}");
        };
        let parsed = serde_json::from_str::<Value>(raw)
            .unwrap_or_else(|_| Value::String(raw.to_string()));
        map.insert(k.to_string(), parsed);
    }
    for item in &args.secrets {
        let Some((k, raw)) = item.split_once('=') else {
            anyhow::bail!("--secret takes KEY=VALUE, not {item:?}");
        };
        map.insert(k.to_string(), Value::String(raw.to_string()));
    }
    Ok(map)
}

async fn forget_plugin_records(
    runtime: &AppRuntime,
    plugin: &str,
    prefix: &str,
) -> anyhow::Result<Value> {
    if prefix.is_empty() {
        anyhow::bail!("give a non-empty --prefix");
    }
    let storage = runtime.plugin_host.storage_for(plugin);
    let pairs = storage.list(prefix, 1000).await?;
    let mut deleted = Vec::with_capacity(pairs.len());
    for (key, _) in pairs {
        storage.delete(&key).await?;
        deleted.push(key);
    }
    Ok(json!({
        "plugin": plugin,
        "deleted": deleted,
    }))
}

// ============================================================================
// `agent chat` (interactive terminal REPL)
// ============================================================================

async fn cmd_chat(args: ChatArgs) -> i32 {
    let db_url = match require_env(DATABASE_URL_ENV, "chat sessions are stored in PostgreSQL") {
        Ok(u) => u,
        Err(code) => return code,
    };
    let home = resolve_home(args.home.as_deref());
    let runtime = match AppRuntime::build(&args.profile, &home, &db_url, args.fake).await {
        Ok(rt) => Arc::new(rt),
        Err(err) => {
            eprintln!("error: {err:#}");
            return EXIT_CONFIG_ERROR;
        }
    };
    if let Err(err) = runtime.start().await {
        eprintln!("error: {err:#}");
        runtime.close().await;
        return 1;
    }

    let code = run_chat_loop(&runtime, args.session).await;
    runtime.close().await;
    code
}

async fn run_chat_loop(runtime: &Arc<AppRuntime>, initial_session: Option<String>) -> i32 {
    let mut session_id = initial_session.unwrap_or_else(new_cli_session_id);
    let model_label = if runtime.fake {
        "echo".to_string()
    } else {
        runtime
            .dynamic_model
            .as_ref()
            .map(|r| r.model_name())
            .unwrap_or_else(|| runtime.profile.model.model.clone())
    };
    print!(
        "agent '{}' | model: {} | session: {}\n{CHAT_HELP}",
        runtime.profile.agent.name, model_label, session_id
    );
    let _ = io::stdout().flush();

    match runtime
        .sessions
        .open_session(
            &runtime.tenant_id,
            &session_id,
            Some(CLI_CHANNEL),
            Some(CLI_USER),
        )
        .await
    {
        Ok(info) if info.message_count > 0 => {
            println!("resumed session {session_id} ({} messages)", info.message_count);
        }
        Ok(_) => {}
        Err(err) => {
            eprintln!("error: {err}");
            return EXIT_CONFIG_ERROR;
        }
    }

    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    loop {
        print!("you> ");
        let _ = io::stdout().flush();
        let line = match lines.next_line().await {
            Ok(Some(l)) => l,
            Ok(None) => {
                println!();
                return 0;
            }
            Err(err) => {
                eprintln!("\nstdin error: {err}");
                return 1;
            }
        };
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        let _ = runtime.refresh().await;

        match text {
            "/exit" | "/quit" => return 0,
            "/help" => {
                print!("{CHAT_HELP}");
                continue;
            }
            "/new" => {
                session_id = new_cli_session_id();
                println!("new session: {session_id}");
                let _ = runtime
                    .sessions
                    .open_session(
                        &runtime.tenant_id,
                        &session_id,
                        Some(CLI_CHANNEL),
                        Some(CLI_USER),
                    )
                    .await;
                continue;
            }
            "/sessions" => {
                match runtime
                    .sessions
                    .list_sessions(&runtime.tenant_id, RECENT_SESSIONS)
                    .await
                {
                    Ok(list) if list.is_empty() => println!("no sessions yet"),
                    Ok(list) => {
                        println!("recent sessions (resume with --session <id>):");
                        for s in list {
                            let mark = if s.session_id == session_id {
                                "  <- current"
                            } else {
                                ""
                            };
                            println!(
                                "  {}  {} messages  updated {}{}",
                                s.session_id,
                                s.message_count,
                                s.updated_at.format("%Y-%m-%d %H:%M"),
                                mark
                            );
                        }
                    }
                    Err(err) => eprintln!("error: {err}"),
                }
                continue;
            }
            "/trace" => match runtime.tracer.last(&runtime.tenant_id, &session_id).await {
                Ok(trace) => print!("{}", format_trace(trace.as_ref())),
                Err(err) => eprintln!("error: {err}"),
            },
            "/prompt" => {
                let snap = runtime.live.current();
                let mem_data = load_session_memory(runtime).await;
                match runtime
                    .prompt
                    .build_session_prompt(&snap.env, &mem_data, &snap.section_names)
                    .await
                {
                    Ok(stored) => {
                        let turn = TurnInfo {
                            now: Utc::now(),
                            channel: Some(CLI_CHANNEL.to_string()),
                            is_group: false,
                            sender_name: None,
                            account_owner_name: None,
                            trusted: None,
                            user_id: None,
                            conversation_id: None,
                        };
                        let step = StepInfo {
                            step: 1,
                            max_steps: snap.loop_config.max_steps,
                            final_call: false,
                        };
                        let ctx = runtime
                            .prompt
                            .build_transient_context(&snap.env, &turn, &step, &[]);
                        println!("--- system prompt ---\n{}", stored.text);
                        println!(
                            "--- context block ---\n{}",
                            if ctx.is_empty() { "(none)" } else { &ctx }
                        );
                    }
                    Err(err) => eprintln!("error: {err}"),
                }
                continue;
            }
            "/context" => {
                let snap = runtime.live.current();
                let history = runtime
                    .sessions
                    .load(&runtime.tenant_id, &session_id)
                    .await
                    .unwrap_or_default();
                let comp = runtime
                    .sessions
                    .load_compaction(&runtime.tenant_id, &session_id)
                    .await
                    .ok()
                    .flatten();
                let first_kept = comp.as_ref().map(|c| c.first_kept.min(history.len())).unwrap_or(0);
                let mem_data = load_session_memory(runtime).await;
                let sys = runtime
                    .prompt
                    .build_session_prompt(&snap.env, &mem_data, &snap.section_names)
                    .await
                    .map(|s| s.text)
                    .unwrap_or_default();
                let schemas = runtime.tools.schemas(None);
                let est = runtime
                    .compactor
                    .estimate_request_tokens(&sys, &history[first_kept..], &schemas);
                println!(
                    "context: ~{est} tokens, {} messages sent",
                    history.len().saturating_sub(first_kept)
                );
                if let Some(pol) = runtime.compactor.active_policy() {
                    let max_out = snap.loop_config.max_output_tokens;
                    println!(
                        "compaction at ~{} tokens (window {}, keeps ~{} recent)",
                        pol.threshold(max_out),
                        pol.window_tokens,
                        pol.keep_budget(max_out)
                    );
                } else {
                    println!("compaction: off (no [context] window_tokens in the profile)");
                }
                if let Some(c) = comp {
                    println!(
                        "summary: {} chars for the first {} of {} messages",
                        c.summary.len(),
                        first_kept,
                        history.len()
                    );
                }
                continue;
            }
            "/compact" => {
                if runtime.compactor.active_policy().is_none() {
                    println!("compaction is off: set [context] window_tokens in the profile");
                    continue;
                }
                let snap = runtime.live.current();
                let history = runtime
                    .sessions
                    .load(&runtime.tenant_id, &session_id)
                    .await
                    .unwrap_or_default();
                let existing = runtime
                    .sessions
                    .load_compaction(&runtime.tenant_id, &session_id)
                    .await
                    .ok()
                    .flatten();
                let mem_data = load_session_memory(runtime).await;
                let sys = runtime
                    .prompt
                    .build_session_prompt(&snap.env, &mem_data, &snap.section_names)
                    .await
                    .map(|s| s.text)
                    .unwrap_or_default();
                let schemas = runtime.tools.schemas(None);
                match runtime.model_router.current().await {
                    Ok(client) => {
                        match runtime
                            .compactor
                            .prepare_history(
                                client.as_ref(),
                                &sys,
                                &history,
                                &schemas,
                                existing.as_ref(),
                                snap.loop_config.max_output_tokens,
                                true,
                            )
                            .await
                        {
                            Ok(res) if res.compacted => {
                                if let Some(rec) = res.record {
                                    let _ = runtime
                                        .sessions
                                        .save_compaction(&runtime.tenant_id, &session_id, &rec)
                                        .await;
                                    println!("compacted up to message {}", rec.first_kept);
                                }
                            }
                            Ok(_) => println!("nothing to compact yet"),
                            Err(err) => eprintln!("error: {err}"),
                        }
                    }
                    Err(err) => eprintln!("error ({}): {err}", err.kind),
                }
                continue;
            }
            "/memory" => {
                let eff = runtime.settings.current_sync();
                if !eff.profile.memory.enabled {
                    println!("memory is off: set [memory] enabled = true in the profile");
                    continue;
                }
                let svc = match MemoryService::new(
                    Arc::clone(&runtime.memory_backend) as Arc<dyn MemoryBackend>,
                    eff.profile.memory_limits(),
                ) {
                    Ok(s) => s,
                    Err(err) => {
                        eprintln!("error: {err}");
                        continue;
                    }
                };
                match svc
                    .snapshot(&runtime.tenant_id, &eff.profile.agent.name, Some(CLI_USER))
                    .await
                {
                    Ok(snap) => {
                        println!("agent notes ({}):", snap.agent_notes.len());
                        for note in snap.agent_notes {
                            println!("  - {note}");
                        }
                        println!("notes about {CLI_USER} ({}):", snap.user_notes.len());
                        for note in snap.user_notes {
                            println!("  - {note}");
                        }
                    }
                    Err(err) => eprintln!("error: {err}"),
                }
                continue;
            }
            other if other.starts_with('/') => {
                print!("unknown command: {other}\n{CHAT_HELP}");
                continue;
            }
            _ => {}
        }

        let lock = match runtime
            .locks
            .acquire(
                &runtime.tenant_id,
                &session_id,
                Some(Duration::from_secs_f64(CLI_LOCK_WAIT_S)),
            )
            .await
        {
            Ok(g) => g,
            Err(err) => {
                if err.downcast_ref::<SessionBusyError>().is_some() {
                    println!("\nthe session is busy with another run; try again in a moment");
                } else {
                    eprintln!("\nlock error: {err}");
                }
                continue;
            }
        };

        let snap = runtime.live.current();
        let observer = Arc::new(ConsoleObserver::new());
        let input = RunTurnInput {
            tenant_id: runtime.tenant_id.clone(),
            agent: snap.agent_name,
            session_id: session_id.clone(),
            user_id: Some(CLI_USER.to_string()),
            channel: Some(CLI_CHANNEL.to_string()),
            conversation_id: Some(session_id.clone()),
            is_group: false,
            sender_name: None,
            account_owner_name: None,
            message_id: None,
            user_text: text.to_string(),
            now: Utc::now(),
            is_proactive: false,
            case_turn_key: None,
            trusted: None,
            env: snap.env,
            section_names: snap.section_names,
            loop_config: snap.loop_config,
            allowed_tools: snap.allowed_tools,
            turn_graph: snap.turn_graph,
            extra_instructions: Vec::new(),
        };

        let outcome = runtime
            .turn_runner
            .run_turn(input, Some(Arc::clone(&observer) as Arc<dyn TurnObserver>))
            .await;
        let _ = lock.release().await;

        match outcome {
            Ok(res) => {
                print!("{}", observer.finish(&res));
                let _ = io::stdout().flush();
            }
            Err(err) => {
                eprintln!("\nerror: {err}");
            }
        }
    }
}

async fn load_session_memory(runtime: &AppRuntime) -> SessionData {
    let eff = runtime.settings.current_sync();
    if !eff.profile.memory.enabled {
        return SessionData::default();
    }
    let Ok(svc) = MemoryService::new(
        Arc::clone(&runtime.memory_backend) as Arc<dyn MemoryBackend>,
        eff.profile.memory_limits(),
    ) else {
        return SessionData::default();
    };
    match svc
        .snapshot(&runtime.tenant_id, &eff.profile.agent.name, Some(CLI_USER))
        .await
    {
        Ok(snap) => SessionData {
            agent_notes: snap.agent_notes,
            user_notes: snap.user_notes,
            hide_agent_memory: false,
            hide_user_memory: false,
        },
        Err(_) => SessionData::default(),
    }
}

fn new_cli_session_id() -> String {
    let hex = Uuid::new_v4().simple().to_string();
    format!("cli-{}", &hex[..8])
}

fn preview(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= PREVIEW_CHARS {
        flat
    } else {
        let mut s: String = flat.chars().take(PREVIEW_CHARS).collect();
        s.push_str("...");
        s
    }
}

fn format_trace(trace: Option<&TurnTrace>) -> String {
    let Some(t) = trace else {
        return "no turn traced in this session yet\n".to_string();
    };
    let outcome = match &t.error_kind {
        Some(ek) => format!("{} ({ek})", t.stop),
        None => t.stop.to_string(),
    };
    let u = &t.usage;
    let short_id: String = t.turn_id.chars().take(8).collect();
    let mut lines = vec![format!(
        "turn {short_id}: {outcome}, {} steps, {:.2}s, in={} out={} cached={}",
        t.steps, t.duration_s, u.input_tokens, u.output_tokens, u.cache_read_tokens
    )];
    for ev in &t.events {
        let label = if ev.name.is_empty() {
            ev.kind.to_string()
        } else {
            format!("{} {}", ev.kind, ev.name)
        };
        let status = if ev.is_error { "error" } else { "ok" };
        let detail = ev
            .detail
            .as_object()
            .filter(|m| !m.is_empty())
            .map(|m| {
                let parts: Vec<String> = m.iter().map(|(k, v)| format!("{k}={v}")).collect();
                format!("  ({})", parts.join(", "))
            })
            .unwrap_or_default();
        lines.push(format!(
            "  step {}  {label}  {:.2}s  {status}{detail}",
            ev.step, ev.duration_s
        ));
    }
    lines.join("\n") + "\n"
}

struct ConsoleObserver {
    mid_line: AtomicBool,
    replying: AtomicBool,
    thinking: AtomicBool,
    streamed: AtomicBool,
}

impl ConsoleObserver {
    fn new() -> Self {
        Self {
            mid_line: AtomicBool::new(false),
            replying: AtomicBool::new(false),
            thinking: AtomicBool::new(false),
            streamed: AtomicBool::new(false),
        }
    }

    fn end_line(&self) {
        if self.mid_line.swap(false, Ordering::AcqRel) {
            println!();
        }
    }

    fn finish(&self, res: &TurnResult) -> String {
        let mut head = if self.mid_line.swap(false, Ordering::AcqRel) {
            "\n".to_string()
        } else {
            String::new()
        };
        if !self.streamed.load(Ordering::Acquire) {
            head.push_str(&format!("agent> {}\n", res.text));
        }
        let u = &res.trace.usage;
        let mut parts = vec![
            format!("steps={}", res.trace.steps),
            format!("{:.1}s", res.trace.duration_s),
            format!("in={}", u.input_tokens),
            format!("out={}", u.output_tokens),
        ];
        if u.cache_read_tokens > 0 {
            parts.push(format!("cached={}", u.cache_read_tokens));
        }
        if u.reasoning_tokens > 0 {
            parts.push(format!("reasoning={}", u.reasoning_tokens));
        }
        parts.push(format!("stop={}", res.trace.stop));
        if res.trace.compactions > 0 {
            parts.push(format!("compactions={}", res.trace.compactions));
        }
        format!("{head}  ({})\n", parts.join(", "))
    }
}

impl TurnObserver for ConsoleObserver {
    fn text(&self, delta: &str) {
        if !self.replying.swap(true, Ordering::AcqRel) {
            self.end_line();
            print!("agent> ");
        }
        print!("{delta}");
        let _ = io::stdout().flush();
        self.mid_line.store(!delta.ends_with('\n'), Ordering::Release);
        self.streamed.store(true, Ordering::Release);
    }

    fn thinking(&self, _delta: &str) {
        if !self.thinking.swap(true, Ordering::AcqRel) && !self.replying.load(Ordering::Acquire) {
            self.end_line();
            println!("  (thinking...)");
        }
    }

    fn tool_start(&self, name: &str, args: &Value) {
        self.end_line();
        let shown = serde_json::to_string(args).unwrap_or_default();
        println!("  [tool] {name}({})", preview(&shown));
        self.replying.store(false, Ordering::Release);
        self.thinking.store(false, Ordering::Release);
    }

    fn tool_end(&self, name: &str, is_error: bool) {
        let status = if is_error { "error" } else { "ok" };
        println!("  [tool] {name} -> {status}");
    }

    fn retry(&self, reason: &str) {
        self.end_line();
        println!("  (the model stopped: {reason}; trying again)");
        self.replying.store(false, Ordering::Release);
        self.thinking.store(false, Ordering::Release);
    }
}
