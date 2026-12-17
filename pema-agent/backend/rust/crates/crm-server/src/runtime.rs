//! Server runtime composition root, live publisher bridge, background loops, and graceful shutdown.
//!
//! Mirrors `pema/composition/app_runtime.py` while strictly enforcing L1–L5:
//! - L2: `/api/v1/agent-gateway/*` is closed (HTTP 404) when `PEMA_AGENT_GATEWAY_PUBLIC_KEYS` is empty.
//! - L3: `AgentEventWorker` is instantiated and spawned ONLY when `settings.agent_events_enabled()`
//!   returns `true`; when `PEMA_AGENT_EVENTS_URL` is unset/empty, it is a complete NO-OP.

use std::fs;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::net::TcpListener;
use tokio::sync::{watch, Notify};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crm_auth_http::CrmHttpState;
use crm_contracts::installation::installation_clinic_id;
use crm_contracts::{LiveEventType as ContractLiveEventType, LivePublisher as ContractLivePublisher, Settings};
use crm_crypto::{load_or_create_key, LocalVolumeMediaStorage, MediaStorage};
use crm_db_core::{AgentEventWorker, AppointmentWaker, ClinicDb};
use crm_live::{
    channel_name, LiveError, LiveEventType as WireLiveEventType, LivePublisher as WireLivePublisher,
    LiveServices, RedisLiveBus,
};
use crm_rules_data::crm_rules::runner::CrmRulesRunner;
use crm_rules_data::crm_rules::sql_store::SqlCrmRuleStore;
use crm_rules_data::retention::{policy_from_settings, start_retention_loop, RetentionRunner, Scope};

use crate::router::build_router;

/// Default maximum Postgres pool connections for the HTTP server (`be_app` role).
const HTTP_DB_MAX_CONNECTIONS: u32 = 20;

/// Coalesce burst appointment updates for 2 seconds before running CRM rules (matches `app_runtime.py`).
const CRM_NUDGE_SETTLE: Duration = Duration::from_secs(2);

/// Bridge adapting `crm_live::LivePublisher` to the `crm_contracts::LivePublisher` trait used by
/// `CrmRulesRunner` and domain services.
pub struct LivePublisherBridge(pub Arc<WireLivePublisher>);

impl ContractLivePublisher for LivePublisherBridge {
    fn emit(&self, event_type: ContractLiveEventType, entity_id: Option<Uuid>) {
        let wire_type = match event_type {
            ContractLiveEventType::TasksChanged => WireLiveEventType::TasksChanged,
            ContractLiveEventType::AppointmentsChanged => WireLiveEventType::AppointmentsChanged,
        };
        self.0.emit(wire_type, entity_id);
    }
}

/// Start the Pema CRM HTTP server and all configured background workers until `SIGINT`/`SIGTERM`.
pub async fn serve(host: &str, port: u16) -> Result<()> {
    let settings = Arc::new(Settings::from_env().context("failed to load PEMA_* settings")?);

    fs::create_dir_all(&settings.data_dir).with_context(|| {
        format!(
            "failed to create PEMA_DATA_DIR at {}",
            settings.data_dir.display()
        )
    })?;

    let signing_key = Arc::new(
        load_or_create_key(&settings.data_dir)
            .context("failed to load or create Ed25519 signing key")?,
    );
    let media_storage: Arc<dyn MediaStorage> =
        Arc::new(LocalVolumeMediaStorage::from_data_dir(&settings.data_dir));

    let db = ClinicDb::connect(&settings, HTTP_DB_MAX_CONNECTIONS, true)
        .await
        .context("failed to connect to clinic database or verify installation clinic_id")?;
    let clinic_id = db.clinic_id();

    let redis_bus = RedisLiveBus::from_url_with_resolver(&settings.redis_url, || {
        let id = installation_clinic_id()
            .map_err(|err| LiveError::ChannelResolution(err.to_string()))?;
        Ok(channel_name(id))
    })
    .context("failed to initialize Redis live event bus")?;
    let live = Arc::new(LiveServices::new(Arc::new(redis_bus)));
    let live_publisher_bridge: Arc<dyn ContractLivePublisher> =
        Arc::new(LivePublisherBridge(Arc::new(live.publisher.clone())));

    let appointment_waker = Arc::new(Notify::new());

    // L3 invariant: instantiate `AgentEventWorker` and its waker ONLY when `PEMA_AGENT_EVENTS_URL`
    // is configured; when unset/empty this remains `None` and no worker ever starts.
    let (agent_events_notify, agent_events_worker) = if settings.agent_events_enabled() {
        let notify = Arc::new(Notify::new());
        let worker_waker = Arc::new(AppointmentWaker::new());
        let worker = AgentEventWorker::from_settings(
            db.clone(),
            &settings,
            Arc::clone(&signing_key),
            worker_waker,
        )
        .context("failed to initialize AgentEventWorker")?;
        if worker.is_some() {
            (Some(notify), worker)
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    let state = CrmHttpState::new(
        db.pool().clone(),
        clinic_id,
        Arc::clone(&settings),
        Arc::clone(&signing_key),
        media_storage,
        Arc::clone(&live),
        Arc::clone(&appointment_waker),
        agent_events_notify.clone(),
    )
    .context("failed to initialize CrmHttpState")?;

    let app = build_router(state);

    let bind_addr = format!("{host}:{port}");
    let listener = TcpListener::bind(&bind_addr)
        .await
        .with_context(|| format!("failed to bind HTTP listener on {bind_addr}"))?;
    let local_addr = listener
        .local_addr()
        .context("failed to read local listener address")?;

    // Start background tasks once the socket is bound.
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let mut background_tasks: Vec<JoinHandle<()>> = Vec::new();

    // 1. Live SSE Redis pub/sub hub.
    live.hub.start();

    // 2. CRM automation rules loop (staff tasks only; woken by appointment changes with 2s settle).
    if settings.crm_runner_interval_seconds > 0 {
        let interval = Duration::from_secs(settings.crm_runner_interval_seconds);
        let pool = db.pool().clone();
        let waker = Arc::clone(&appointment_waker);
        let publisher = Arc::clone(&live_publisher_bridge);
        let rx = shutdown_rx.clone();
        background_tasks.push(tokio::spawn(async move {
            run_crm_rules_loop(pool, clinic_id, interval, waker, publisher, rx).await;
        }));
    } else {
        tracing::info!("periodic crm-rules runner is disabled (interval = 0)");
    }

    // 3. Outbound agent-events worker (L3: strictly gated on `settings.agent_events_enabled()`).
    if let (Some(notify), Some(worker)) = (agent_events_notify, agent_events_worker) {
        let rx = shutdown_rx.clone();
        tracing::info!("starting outbound agent-events worker");
        background_tasks.push(tokio::spawn(async move {
            run_agent_events_loop(worker, notify, rx).await;
        }));
    }

    // 4. Periodic clinic data retention loop.
    let retention_settings = Arc::clone(&settings);
    let retention_runner = RetentionRunner::with_policy_provider(
        db.pool().clone(),
        Arc::new(move || policy_from_settings(&retention_settings)),
    )
    .with_scopes(vec![Scope::Clinic]);
    let retention_handle = start_retention_loop(
        retention_runner,
        settings.retention_interval_seconds,
        None,
    );

    tracing::info!(
        addr = %local_addr,
        clinic_id = %clinic_id,
        environment = %settings.environment,
        agent_gateway_enabled = settings.agent_gateway_enabled(),
        agent_events_enabled = settings.agent_events_enabled(),
        "pema-crm listening"
    );

    let serve_result = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await;

    // Graceful shutdown of background workers, live hub/publisher, and database pool.
    let _ = shutdown_tx.send(true);

    if let Some(handle) = retention_handle {
        handle.abort();
        let _ = handle.await;
    }

    for handle in background_tasks {
        if let Err(err) = handle.await {
            if !err.is_cancelled() {
                tracing::warn!(error = %err, "background task exited with join error");
            }
        }
    }

    live.close().await;
    db.close().await;
    tracing::info!("pema-crm shutdown complete");

    serve_result.context("HTTP server exited with error")
}

async fn run_crm_rules_loop(
    pool: sqlx::PgPool,
    clinic_id: Uuid,
    interval: Duration,
    appointment_waker: Arc<Notify>,
    publisher: Arc<dyn ContractLivePublisher>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let runner = CrmRulesRunner::with_publisher(SqlCrmRuleStore::new(pool), publisher);

    while !*shutdown_rx.borrow() {
        match runner.run_for_clinic(clinic_id, None).await {
            Ok(report) => {
                tracing::info!(
                    tasks_created = report.tasks_created,
                    tasks_superseded = report.tasks_superseded,
                    "crm rules ran"
                );
            }
            Err(err) => {
                tracing::error!(code = %err.code, message = %err.message, "crm rules run failed");
            }
        }

        let woke_by_appointment = tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut shutdown_rx) => break,
            _ = appointment_waker.notified() => true,
            _ = tokio::time::sleep(interval) => false,
        };

        if woke_by_appointment {
            let should_stop = tokio::select! {
                biased;
                _ = wait_for_shutdown(&mut shutdown_rx) => true,
                _ = tokio::time::sleep(CRM_NUDGE_SETTLE) => false,
            };
            if should_stop {
                break;
            }
            // Drain any permit accumulated during the 2-second settle window so a burst of
            // appointment changes becomes a single rules run (matches `self._crm_wake.clear()`).
            tokio::select! {
                biased;
                _ = appointment_waker.notified() => {}
                _ = std::future::ready(()) => {}
            }
        }
    }
}

async fn run_agent_events_loop(
    worker: AgentEventWorker,
    http_notify: Arc<Notify>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let forwarder = async {
        loop {
            http_notify.notified().await;
            worker.wake();
        }
    };

    tokio::select! {
        biased;
        _ = wait_for_shutdown(&mut shutdown_rx) => {}
        _ = worker.run() => {}
        _ = forwarder => {}
    }
}

async fn wait_for_shutdown(shutdown_rx: &mut watch::Receiver<bool>) {
    if *shutdown_rx.borrow() {
        return;
    }
    while shutdown_rx.changed().await.is_ok() {
        if *shutdown_rx.borrow() {
            return;
        }
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!(error = %err, "failed to install Ctrl+C signal handler");
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to install SIGTERM signal handler");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {
            tracing::info!("received SIGINT, starting graceful shutdown");
        }
        _ = terminate => {
            tracing::info!("received SIGTERM, starting graceful shutdown");
        }
    }
}
