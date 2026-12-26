//! Máy chủ HTTP và công cụ CLI của connector hub (`hub-server`).
#![forbid(unsafe_code)]

mod auth;
mod config;
mod error;
mod routes_admin;
mod routes_connector;
mod routes_internal;
mod routes_webhook;
mod state;
mod workers;

use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use hub_pancake::PancakeService;
use hub_proto::ConnectorKind;
use hub_store::HubStore;
use hub_tiktok::TikTokService;
use serde_json::{json, Value};
use tokio::sync::watch;
use tower_http::services::ServeDir;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

use crate::config::{Config, MigrateConfig, DEFAULT_HEALTHCHECK_URL};
use crate::routes_admin::{admin_plugin_router, admin_ui_router};
use crate::routes_connector::connector_router;
use crate::routes_internal::internal_router;
use crate::routes_webhook::webhook_router;
use crate::state::AppState;
use crate::workers::spawn_workers;

const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
const HEALTHCHECK_TIMEOUT: Duration = Duration::from_secs(5);

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("migrate") => {
            init_tracing();
            let code = run_migrate().await;
            std::process::exit(code);
        }
        Some("healthcheck") => {
            let url = parse_healthcheck_url(&args[1..]);
            let code = run_healthcheck(&url).await;
            std::process::exit(code);
        }
        None | Some("serve") => {
            init_tracing();
            if let Err(err) = run_server().await {
                error!(%err, "hub-server dừng do lỗi khởi động");
                std::process::exit(2);
            }
        }
        Some(other) => {
            eprintln!("Lệnh không hỗ trợ: {other}. Hỗ trợ: serve, migrate, healthcheck [--url <url>].");
            std::process::exit(2);
        }
    }
}

fn init_tracing() {
    // Giữ mức WARN cho reqwest/hyper để tránh in URL có token ra log.
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,reqwest=warn,hyper=warn,hyper_util=warn,h2=warn"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

async fn run_migrate() -> i32 {
    let cfg = match MigrateConfig::from_env() {
        Ok(c) => c,
        Err(err) => {
            error!(%err, "thiếu cấu hình migrate");
            return 1;
        }
    };

    match hub_store::bootstrap_and_migrate(&cfg.migration_database_url, &cfg.app_password).await {
        Ok(()) => {
            info!("bootstrap và migrate cơ sở dữ liệu pema_hub_conn hoàn tất");
            0
        }
        Err(err) => {
            error!(%err, "migrate cơ sở dữ liệu thất bại");
            1
        }
    }
}

fn parse_healthcheck_url(args: &[String]) -> String {
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--url" {
            if let Some(url) = args.get(i + 1) {
                return url.clone();
            }
        } else if let Some(url) = args[i].strip_prefix("--url=") {
            return url.to_string();
        }
        i += 1;
    }
    DEFAULT_HEALTHCHECK_URL.to_string()
}

async fn run_healthcheck(url: &str) -> i32 {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(HEALTHCHECK_TIMEOUT)
        .timeout(HEALTHCHECK_TIMEOUT)
        .build()
    else {
        return 1;
    };
    match client.get(url).send().await {
        Ok(resp) if resp.status().is_success() => 0,
        _ => 1,
    }
}

async fn run_server() -> anyhow::Result<()> {
    let cfg = Config::from_env()?;
    let store = HubStore::connect(&cfg.database_url, &cfg.secret_key).await?;
    let pancake = PancakeService::new(store.clone())?;
    let tiktok = TikTokService::new(store.clone())?;

    let ui_dir = cfg.ui_dir.clone();
    let listen_addr = cfg.listen_addr;
    if cfg.pancake_connector_key.is_empty() {
        warn!("PANCAKE_CONNECTOR_KEY trống: kênh Pancake sẽ không nhận hoặc đẩy sự kiện với agent");
    }
    if cfg.tiktok_connector_key.is_empty() {
        warn!("TIKTOK_CONNECTOR_KEY trống: kênh TikTok sẽ không nhận hoặc đẩy sự kiện với agent");
    }
    if cfg.internal_key.is_empty() {
        warn!("PEMA_HUB_INTERNAL_KEY trống: mọi gọi /internal/v1/* sẽ bị từ chối 401");
    }

    let state = AppState::new(cfg, store, pancake, tiktok)?;
    let app = build_router(state.clone(), &ui_dir);

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let worker_handles = spawn_workers(state, shutdown_rx);

    let listener = tokio::net::TcpListener::bind(listen_addr).await?;
    info!(%listen_addr, ui_dir = %ui_dir.display(), "hub-server đang lắng nghe");

    let serve_res = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            let _ = shutdown_tx.send(true);
        })
        .await;

    for handle in worker_handles {
        handle.abort();
    }

    serve_res?;
    Ok(())
}

fn build_router(state: AppState, ui_dir: &std::path::Path) -> Router {
    let pancake_scope = build_connector_scope(state.clone(), ConnectorKind::Pancake, ui_dir);
    let tiktok_scope = build_connector_scope(state.clone(), ConnectorKind::Tiktok, ui_dir);

    let mut app = Router::new()
        .route("/health", get(handle_health))
        .route("/ready", get(handle_ready).with_state(state.clone()))
        .nest("/pancake", pancake_scope)
        .nest("/tiktok", tiktok_scope)
        .nest(
            "/v1/plugins/pancake",
            admin_plugin_router(state.clone(), ConnectorKind::Pancake),
        )
        .nest(
            "/v1/plugins/tiktok",
            admin_plugin_router(state.clone(), ConnectorKind::Tiktok),
        )
        .nest("/internal/v1", internal_router(state.clone()))
        .merge(webhook_router(state));

    if ui_dir.is_dir() {
        app = app.nest_service("/ui", ServeDir::new(ui_dir));
    } else {
        warn!(
            path = %ui_dir.display(),
            "thư mục HUB_UI_DIR chưa tồn tại, bỏ qua phục vụ tệp tĩnh /ui"
        );
    }

    app.layer(middleware::from_fn(cache_control_middleware))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

fn build_connector_scope(
    state: AppState,
    connector: ConnectorKind,
    ui_dir: &std::path::Path,
) -> Router {
    let plugin_path = format!("/v1/plugins/{}", connector.as_str());
    let mut scope = Router::new()
        .merge(connector_router(state.clone(), connector))
        .merge(admin_ui_router(state.clone(), connector))
        .nest(&plugin_path, admin_plugin_router(state, connector));

    if ui_dir.is_dir() {
        scope = scope.nest_service("/ui", ServeDir::new(ui_dir));
    }
    scope
}

async fn handle_health() -> Json<Value> {
    Json(json!({ "ok": true }))
}

async fn handle_ready(State(state): State<AppState>) -> Response {
    match state.store.ping().await {
        Ok(()) => (StatusCode::OK, Json(json!({ "ok": true }))).into_response(),
        Err(err) => {
            warn!(%err, "readiness ping failed");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "ok": false, "error": "Cơ sở dữ liệu chưa sẵn sàng." })),
            )
                .into_response()
        }
    }
}

async fn cache_control_middleware(request: Request, next: Next) -> Response {
    let path = request.uri().path().to_string();
    let mut response = next.run(request).await;
    if path.ends_with("/ui/client.js") {
        response
            .headers_mut()
            .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    } else if !path.contains("/ui/") {
        response
            .headers_mut()
            .entry(CACHE_CONTROL)
            .or_insert_with(|| HeaderValue::from_static("no-store"));
    }
    response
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
        } else {
            std::future::pending::<()>().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
