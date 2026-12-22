//! Zalo connector HTTP server and healthcheck CLI binary (`zalo-connector`).

mod callback;
mod internal;
mod routes;
mod service;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Request};
use axum::http::header::CACHE_CONTROL;
use axum::http::HeaderValue;
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};
use tower_http::services::ServeDir;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;
use zalo_crypto_store::{AgentLogins, Config, Seal, Store};
use zalo_domain::prune_shared_media;
use zalo_persistence::{AgentClient, OutboxLimits};

use crate::callback::{callback_router, Sender};
use crate::internal::internal_routes;
use crate::routes::{account_routes, hook_routes, require_admin_middleware};
use crate::service::ZaloService;

const PRUNE_EVERY_S: u64 = 3600;
const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
const DEFAULT_HEALTHCHECK_URL: &str = "http://127.0.0.1:8089/ready";

async fn ready() -> Json<Value> {
    Json(json!({ "ok": true }))
}

async fn admin_ui() -> Json<Value> {
    Json(json!({
        "name": "zalo",
        "script": "/ui/client.js",
        "styles": []
    }))
}

async fn cache_control_middleware(request: Request, next: Next) -> Response {
    let path = request.uri().path().to_string();
    let mut response = next.run(request).await;
    if path == "/ui/client.js" {
        response
            .headers_mut()
            .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    } else if !path.starts_with("/ui/") {
        response
            .headers_mut()
            .entry(CACHE_CONTROL)
            .or_insert_with(|| HeaderValue::from_static("no-store"));
    }
    response
}

async fn prune_forever(sender: Sender, agent: AgentClient, media_dir: PathBuf, keep: Duration) {
    loop {
        let _ = sender.prune().await;
        agent.prune().await;
        let dir = media_dir.clone();
        match tokio::task::spawn_blocking(move || prune_shared_media(&dir, keep)).await {
            Ok(0) => {}
            Ok(count) => info!("{} old shared media files deleted", count),
            Err(err) => warn!("shared media cleanup failed ({})", err),
        }
        tokio::time::sleep(Duration::from_secs(PRUNE_EVERY_S)).await;
    }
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

fn parse_healthcheck_url(args: &[String]) -> String {
    let mut i = 1usize;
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
        .timeout(Duration::from_secs(3))
        .build()
    else {
        return 1;
    };
    match client.get(url).send().await {
        Ok(resp) if resp.status() == reqwest::StatusCode::OK => 0,
        _ => 1,
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("healthcheck") {
        let url = parse_healthcheck_url(&args);
        let code = run_healthcheck(&url).await;
        std::process::exit(code);
    }

    // Keep reqwest/hyper at WARN by default so Zalo Bot API URLs containing bot tokens are never logged.
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,reqwest=warn,hyper=warn,hyper_util=warn,h2=warn"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let config = match Config::from_env() {
        Ok(cfg) => cfg,
        Err(err) => {
            error!("cannot start: {}", err);
            std::process::exit(2);
        }
    };

    if let Err(err) = std::fs::create_dir_all(&config.data_dir) {
        error!("cannot start: failed to create data_dir: {}", err);
        std::process::exit(2);
    }

    if let Err(err) = std::fs::create_dir_all(&config.shared_media_dir) {
        error!("cannot start: failed to create shared_media_dir: {}", err);
        std::process::exit(2);
    }

    let store = match Store::open(config.data_dir.join("zalo.db")) {
        Ok(s) => s,
        Err(err) => {
            error!("cannot start: {}", err);
            std::process::exit(2);
        }
    };

    let seal = match Seal::new(&config.secret_key) {
        Ok(s) => s,
        Err(err) => {
            error!("cannot start: {}", err);
            std::process::exit(2);
        }
    };

    let agent = AgentClient::new(
        store.clone(),
        &config.agent_url,
        &config.callback_url,
        &config.connector_name,
        &config.connector_key,
        OutboxLimits {
            max_age_s: config.outbox_max_age_s,
            max_rows: config.outbox_max_rows,
        },
    );

    let service = match ZaloService::new(config.clone(), store.clone(), seal, agent.clone()) {
        Ok(svc) => svc,
        Err(err) => {
            error!("cannot start: {}", err);
            std::process::exit(2);
        }
    };

    let sender = Sender::new(config.clone(), service.clone(), store.clone());
    let logins = AgentLogins::new(&config.agent_url);

    if config.connector_key.is_empty() {
        if config.headless || config.internal_secret.is_some() {
            info!(
                "CONNECTOR_KEY is not set: running in standalone/internal mode without agent callbacks"
            );
        } else {
            error!(
                "CONNECTOR_KEY is not set: this service cannot talk to the agent (messages are not kept for it)"
            );
        }
    }

    service.start();
    let agent_job = tokio::spawn({
        let agent = agent.clone();
        async move {
            agent.run().await;
        }
    });
    let sender_job = tokio::spawn({
        let sender = sender.clone();
        async move {
            sender.run().await;
        }
    });
    let prune_job = tokio::spawn({
        let sender = sender.clone();
        let agent = agent.clone();
        let media_dir = config.shared_media_dir.clone();
        let keep = Duration::from_secs(config.shared_media_keep_s);
        async move {
            prune_forever(sender, agent, media_dir, keep).await;
        }
    });

    let admin_plugin_routes = account_routes(service.clone()).layer(
        middleware::from_fn_with_state(logins.clone(), require_admin_middleware),
    );

    let mut app = Router::new()
        .merge(callback_router(config.clone(), sender.clone()))
        .nest("/v1/plugins/zalo", admin_plugin_routes)
        .nest("/v1/hooks/zalo", hook_routes(service.clone()))
        .route("/ready", get(ready));

    if config.internal_secret.is_some() {
        app = app.nest(
            "/internal/v1",
            internal_routes(config.clone(), service.clone(), sender.clone()),
        );
        info!("internal API enabled at /internal/v1");
        if !config.connector_key.is_empty() {
            warn!(
                "ZALO_INTERNAL_SECRET is set while an agent is connected: /internal/v1/send sends straight to Zalo, without the agent's role assignment"
            );
        }
    }

    if config.headless {
        info!("ZALO_HEADLESS=true: admin UI disabled");
    } else {
        let admin_ui_route = Router::new()
            .route("/v1/admin/ui", get(admin_ui))
            .layer(middleware::from_fn_with_state(
                logins,
                require_admin_middleware,
            ));
        app = app.merge(admin_ui_route);

        if config.ui_dir.is_dir() {
            app = app.nest_service("/ui", ServeDir::new(&config.ui_dir));
        } else {
            warn!(
                "the admin page is not built: {} is not a folder",
                config.ui_dir.display()
            );
        }
    }

    let app = app
        .layer(middleware::from_fn(cache_control_middleware))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES));

    if !config.reachable_on_loopback() {
        warn!(
            "ZALO_BIND_ADDR={} does not answer on 127.0.0.1: personal accounts (bridge events) and the default health check will not work",
            config.bind_addr
        );
    }
    let addr = SocketAddr::new(config.bind_addr, config.port);
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(err) => {
            error!("cannot bind {}: {}", addr, err);
            agent_job.abort();
            sender_job.abort();
            prune_job.abort();
            service.close().await;
            agent.close();
            store.close();
            std::process::exit(1);
        }
    };

    info!("Zalo connector listening on {}", addr);

    if let Err(err) = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
    {
        error!("server error: {}", err);
    }

    agent_job.abort();
    sender_job.abort();
    prune_job.abort();
    let _ = agent_job.await;
    let _ = sender_job.await;
    let _ = prune_job.await;

    service.close().await;
    agent.close();
    store.close();
}
