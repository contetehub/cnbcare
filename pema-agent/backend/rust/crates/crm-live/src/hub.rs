//! Per-process fan-out hub: one bus subscription, many SSE client streams via `tokio::sync::broadcast`.
//!
//! Mirrors `pema/live/hub.py`:
//! - Opens ONE bus listener per process and fans out every event to all active SSE streams
//!   via `tokio::sync::broadcast`.
//! - Enforces `MAX_STREAMS_PER_USER` (5) and `MAX_STREAMS_TOTAL` (200), returning
//!   `TooManyStreamsError` (HTTP 429) past either limit.
//! - Reconnects automatically with growing backoff `(0.5s, 1s, 2s, 5s, 10s)` when Redis drops,
//!   closing open SSE streams so clients reconnect (receiving 503 while down and falling back to polling).
//! - Shuts down cleanly on `close()` / shutdown signal, closing every open stream and releasing resources.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use tokio::sync::{broadcast, watch, Mutex as AsyncMutex};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::bus::LiveEventBus;
use crate::wire::{LiveEventType, LiveEventWire, TooManyStreamsError};

/// Maximum concurrent SSE streams per authenticated staff user.
pub const MAX_STREAMS_PER_USER: usize = 5;
/// Maximum concurrent SSE streams per API process.
pub const MAX_STREAMS_TOTAL: usize = 200;
/// Maximum distinct `(type, id)` keys kept per stream batch before collapsing IDs to `None`.
pub const MAX_PENDING_KEYS: usize = 200;
/// Default `tokio::sync::broadcast` ring buffer capacity.
pub const DEFAULT_BROADCAST_CAPACITY: usize = 1024;
/// Default reconnect backoff delays when the bus is unreachable or drops.
pub const RECONNECT_DELAYS: [Duration; 5] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
];

/// Configuration for `LiveHub`.
#[derive(Debug, Clone)]
pub struct HubConfig {
    pub max_per_user: usize,
    pub max_total: usize,
    pub broadcast_capacity: usize,
    pub reconnect_delays: Vec<Duration>,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            max_per_user: MAX_STREAMS_PER_USER,
            max_total: MAX_STREAMS_TOTAL,
            broadcast_capacity: DEFAULT_BROADCAST_CAPACITY,
            reconnect_delays: RECONNECT_DELAYS.to_vec(),
        }
    }
}

/// Messages fanned out over `LiveHub`'s `tokio::sync::broadcast` channel.
#[derive(Debug, Clone)]
pub enum HubMessage {
    /// A valid live event received from the bus.
    Event(LiveEventWire),
    /// The bus connection broke; every active SSE stream must close so clients reconnect.
    BusLost,
}

/// Result of awaiting the next coalesced batch on a `LiveSubscription`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchOutcome {
    /// One or more deduplicated events arrived.
    Events(Vec<LiveEventWire>),
    /// Nothing arrived before the wait duration elapsed.
    Timeout,
    /// Subscription was closed (bus lost, hub shut down, or explicitly closed).
    Closed,
}

/// Per-process live fan-out hub backed by `tokio::sync::broadcast`.
#[derive(Clone)]
pub struct LiveHub {
    inner: Arc<LiveHubInner>,
}

struct LiveHubInner {
    bus: Arc<dyn LiveEventBus>,
    config: HubConfig,
    broadcast_tx: broadcast::Sender<HubMessage>,
    ready_tx: watch::Sender<bool>,
    ready_rx: watch::Receiver<bool>,
    shutdown_tx: watch::Sender<bool>,
    shutdown_rx: watch::Receiver<bool>,
    disconnect_tx: watch::Sender<u64>,
    disconnect_rx: watch::Receiver<u64>,
    registry: Arc<StdMutex<StreamRegistry>>,
    started: AtomicBool,
    task: AsyncMutex<Option<JoinHandle<()>>>,
}

#[derive(Default)]
struct StreamRegistry {
    total: usize,
    per_user: HashMap<Uuid, usize>,
}

impl StreamRegistry {
    fn release(&mut self, user_id: Uuid) {
        self.total = self.total.saturating_sub(1);
        if let Some(count) = self.per_user.get_mut(&user_id) {
            if *count <= 1 {
                self.per_user.remove(&user_id);
            } else {
                *count -= 1;
            }
        }
    }
}

impl LiveHub {
    /// Create a new `LiveHub` with default limits and reconnect backoff.
    pub fn new(bus: Arc<dyn LiveEventBus>) -> Self {
        Self::with_config(bus, HubConfig::default())
    }

    /// Create a new `LiveHub` with custom configuration.
    pub fn with_config(bus: Arc<dyn LiveEventBus>, mut config: HubConfig) -> Self {
        if config.reconnect_delays.is_empty() {
            config.reconnect_delays = RECONNECT_DELAYS.to_vec();
        }
        let capacity = config.broadcast_capacity.max(32);
        let (broadcast_tx, _) = broadcast::channel(capacity);
        let (ready_tx, ready_rx) = watch::channel(false);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (disconnect_tx, disconnect_rx) = watch::channel(0u64);

        Self {
            inner: Arc::new(LiveHubInner {
                bus,
                config,
                broadcast_tx,
                ready_tx,
                ready_rx,
                shutdown_tx,
                shutdown_rx,
                disconnect_tx,
                disconnect_rx,
                registry: Arc::new(StdMutex::new(StreamRegistry::default())),
                started: AtomicBool::new(false),
                task: AsyncMutex::new(None),
            }),
        }
    }

    /// Start the background bus listener task (idempotent).
    pub fn start(&self) {
        if self
            .inner
            .started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }

        // Reset shutdown flag in case hub is restarted cleanly.
        let _ = self.inner.shutdown_tx.send(false);

        let inner = Arc::clone(&self.inner);
        let handle = tokio::spawn(async move {
            inner.run_loop().await;
        });

        let inner_store = Arc::clone(&self.inner);
        tokio::spawn(async move {
            let mut guard = inner_store.task.lock().await;
            if guard.is_none() {
                *guard = Some(handle);
            } else {
                handle.abort();
            }
        });
    }

    /// Start the background bus listener and attach an external shutdown signal future.
    ///
    /// When `shutdown_signal` resolves, the hub triggers a clean shutdown, stopping the
    /// Redis listener and closing every open SSE stream.
    pub fn start_with_shutdown<F>(&self, shutdown_signal: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        self.start();
        let hub = self.clone();
        tokio::spawn(async move {
            shutdown_signal.await;
            hub.close().await;
        });
    }

    /// Signal the hub to stop immediately without awaiting task termination.
    pub fn trigger_shutdown(&self) {
        let _ = self.inner.shutdown_tx.send(true);
        let _ = self.inner.ready_tx.send(false);
        let _ = self.inner.broadcast_tx.send(HubMessage::BusLost);
    }

    /// Gracefully shut down the hub: notify all open SSE streams to end and await
    /// the background Redis listener task until it exits cleanly.
    pub async fn close(&self) {
        self.trigger_shutdown();
        let handle = {
            let mut guard = self.inner.task.lock().await;
            guard.take()
        };
        if let Some(handle) = handle {
            let _ = handle.await;
        }
        self.inner.started.store(false, Ordering::SeqCst);
    }

    /// Whether the underlying bus subscription is currently active and delivering events.
    pub fn is_available(&self) -> bool {
        *self.inner.ready_rx.borrow()
    }

    /// Wait up to `wait` for the hub's bus subscription to become active.
    ///
    /// Starts the hub automatically if it has not been started yet (matching `hub.py`).
    pub async fn wait_available(&self, wait: Duration) -> bool {
        if !self.inner.started.load(Ordering::SeqCst) {
            self.start();
        }
        if self.is_available() {
            return true;
        }
        let mut rx = self.inner.ready_rx.clone();
        let _ = tokio::time::timeout(wait, rx.wait_for(|&ready| ready)).await;
        self.is_available()
    }

    /// Open a new SSE stream subscription for `user_id`.
    ///
    /// Enforces both per-process (`max_total`) and per-user (`max_per_user`) limits.
    /// Dropping the returned `LiveSubscription` automatically releases its slot.
    pub fn subscribe(&self, user_id: Uuid) -> Result<LiveSubscription, TooManyStreamsError> {
        {
            let mut reg = match self.inner.registry.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            if reg.total >= self.inner.config.max_total {
                return Err(TooManyStreamsError::installation());
            }
            let user_streams = reg.per_user.get(&user_id).copied().unwrap_or(0);
            if user_streams >= self.inner.config.max_per_user {
                return Err(TooManyStreamsError::user());
            }
            reg.total += 1;
            *reg.per_user.entry(user_id).or_insert(0) += 1;
        }

        let rx = self.inner.broadcast_tx.subscribe();
        let mut shutdown_rx = self.inner.shutdown_rx.clone();
        let _ = shutdown_rx.borrow_and_update();
        let mut disconnect_rx = self.inner.disconnect_rx.clone();
        let _ = disconnect_rx.borrow_and_update();

        Ok(LiveSubscription {
            user_id,
            rx,
            shutdown_rx,
            disconnect_rx,
            registry: Arc::clone(&self.inner.registry),
            closed: AtomicBool::new(false),
            released: AtomicBool::new(false),
        })
    }

    /// Explicitly unsubscribe and close a subscription (idempotent; also happens on `Drop`).
    pub fn unsubscribe(&self, sub: &LiveSubscription) {
        sub.close();
    }

    /// Current total number of active SSE subscriptions in this process.
    pub fn stream_count(&self) -> usize {
        let reg = match self.inner.registry.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        reg.total
    }

    /// Current number of active SSE subscriptions for `user_id`.
    pub fn streams_of(&self, user_id: Uuid) -> usize {
        let reg = match self.inner.registry.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        reg.per_user.get(&user_id).copied().unwrap_or(0)
    }

    /// Subscribe directly to raw `HubMessage` broadcast frames (for diagnostics/observability).
    pub fn broadcast_receiver(&self) -> broadcast::Receiver<HubMessage> {
        self.inner.broadcast_tx.subscribe()
    }
}

impl LiveHubInner {
    async fn run_loop(&self) {
        let mut shutdown_rx = self.shutdown_rx.clone();
        let mut attempt: usize = 0;

        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            let listener_res = tokio::select! {
                biased;
                _ = wait_shutdown(&mut shutdown_rx) => break,
                res = self.bus.listen() => res,
            };

            let mut listener = match listener_res {
                Ok(listener) => listener,
                Err(err) => {
                    tracing::warn!(err = %err, attempt = attempt, "live bus not reachable");
                    let delay = self.reconnect_delay(attempt);
                    attempt = attempt.saturating_add(1);
                    if sleep_or_shutdown(delay, &mut shutdown_rx).await {
                        break;
                    }
                    continue;
                }
            };

            attempt = 0;
            let _ = self.ready_tx.send(true);

            let shutdown_requested = loop {
                tokio::select! {
                    biased;
                    _ = wait_shutdown(&mut shutdown_rx) => {
                        break true;
                    }
                    event_res = listener.next_event() => {
                        match event_res {
                            Ok(event) => {
                                let _ = self.broadcast_tx.send(HubMessage::Event(event));
                            }
                            Err(err) => {
                                tracing::warn!(err = %err, "live bus connection lost");
                                break false;
                            }
                        }
                    }
                }
            };

            let _ = self.ready_tx.send(false);
            listener.close().await;

            // Notify every active SSE stream to end so browsers reconnect
            // (getting 503 while Redis is down and falling back to polling).
            self.disconnect_tx.send_modify(|gen| *gen = gen.wrapping_add(1));
            let _ = self.broadcast_tx.send(HubMessage::BusLost);

            if shutdown_requested || *shutdown_rx.borrow() {
                break;
            }

            let delay = self.reconnect_delay(0);
            if sleep_or_shutdown(delay, &mut shutdown_rx).await {
                break;
            }
        }

        let _ = self.ready_tx.send(false);
    }

    fn reconnect_delay(&self, attempt: usize) -> Duration {
        let idx = attempt.min(self.config.reconnect_delays.len().saturating_sub(1));
        self.config
            .reconnect_delays
            .get(idx)
            .copied()
            .unwrap_or_else(|| Duration::from_millis(500))
    }
}

async fn wait_shutdown(shutdown_rx: &mut watch::Receiver<bool>) {
    if *shutdown_rx.borrow() {
        return;
    }
    while shutdown_rx.changed().await.is_ok() {
        if *shutdown_rx.borrow() {
            return;
        }
    }
}

/// Sleep for `delay`, returning `true` if shutdown was signaled while sleeping.
async fn sleep_or_shutdown(delay: Duration, shutdown_rx: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        biased;
        _ = wait_shutdown(shutdown_rx) => true,
        _ = tokio::time::sleep(delay) => false,
    }
}

/// One active SSE stream subscription owned by an HTTP connection.
///
/// Automatically releases its per-user and per-process slots on `close()` or `Drop`.
pub struct LiveSubscription {
    user_id: Uuid,
    rx: broadcast::Receiver<HubMessage>,
    shutdown_rx: watch::Receiver<bool>,
    disconnect_rx: watch::Receiver<u64>,
    registry: Arc<StdMutex<StreamRegistry>>,
    closed: AtomicBool,
    released: AtomicBool,
}

impl LiveSubscription {
    /// Authenticated staff user ID owning this subscription.
    pub fn user_id(&self) -> Uuid {
        self.user_id
    }

    /// Returns `true` if this subscription has been closed or the hub is shutting down.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire) || *self.shutdown_rx.borrow()
    }

    /// Close this subscription and immediately release its slot in `LiveHub` (idempotent).
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.release_slot();
    }

    fn release_slot(&self) {
        if self
            .released
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            let mut reg = match self.registry.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            reg.release(self.user_id);
        }
    }

    /// Wait up to `wait` for the next deduplicated batch of live events.
    ///
    /// Deduplicates identical `(type, id)` pairs and collapses IDs to `None` when
    /// distinct pending keys exceed `max_pending_keys` or when the broadcast ring buffer
    /// lags behind a slow consumer.
    pub async fn next_batch(&mut self, wait: Duration, max_pending_keys: usize) -> BatchOutcome {
        if self.is_closed() {
            self.close();
            return BatchOutcome::Closed;
        }

        if self.disconnect_rx.has_changed().unwrap_or(true) {
            self.close();
            return BatchOutcome::Closed;
        }

        let first = tokio::select! {
            biased;
            res = self.shutdown_rx.changed() => {
                if res.is_err() || *self.shutdown_rx.borrow() {
                    self.close();
                    return BatchOutcome::Closed;
                }
                return BatchOutcome::Timeout;
            }
            res = self.disconnect_rx.changed() => {
                let _ = res;
                self.close();
                return BatchOutcome::Closed;
            }
            res = tokio::time::timeout(wait, self.rx.recv()) => {
                match res {
                    Ok(recv_res) => recv_res,
                    Err(_) => return BatchOutcome::Timeout,
                }
            }
        };

        let mut batch = PendingBatch::new(max_pending_keys);
        match first {
            Ok(HubMessage::Event(event)) => batch.push(event),
            Ok(HubMessage::BusLost) => {
                self.close();
                return BatchOutcome::Closed;
            }
            Err(broadcast::error::RecvError::Closed) => {
                self.close();
                return BatchOutcome::Closed;
            }
            Err(broadcast::error::RecvError::Lagged(_)) => {
                batch.collapse_all_types();
            }
        }

        // Drain any immediately queued messages so bursts coalesce into one batch.
        loop {
            match self.rx.try_recv() {
                Ok(HubMessage::Event(event)) => batch.push(event),
                Ok(HubMessage::BusLost) => {
                    self.close();
                    return BatchOutcome::Closed;
                }
                Err(broadcast::error::TryRecvError::Empty) => break,
                Err(broadcast::error::TryRecvError::Closed) => {
                    self.close();
                    return BatchOutcome::Closed;
                }
                Err(broadcast::error::TryRecvError::Lagged(_)) => {
                    batch.collapse_all_types();
                }
            }
        }

        BatchOutcome::Events(batch.into_vec())
    }
}

impl Drop for LiveSubscription {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        self.release_slot();
    }
}

/// Bounded, insertion-ordered deduplicating batch mirroring `Subscription._pending` in `hub.py`.
struct PendingBatch {
    max_keys: usize,
    collapsed: bool,
    order: Vec<LiveEventWire>,
    seen: HashSet<LiveEventWire>,
}

impl PendingBatch {
    fn new(max_keys: usize) -> Self {
        Self {
            max_keys: max_keys.max(1),
            collapsed: false,
            order: Vec::new(),
            seen: HashSet::new(),
        }
    }

    fn push(&mut self, event: LiveEventWire) {
        if self.collapsed {
            let coarse = event.without_id();
            if self.seen.insert(coarse.clone()) {
                self.order.push(coarse);
            }
            return;
        }

        if self.seen.contains(&event) {
            return;
        }

        if self.order.len() >= self.max_keys {
            self.collapse_existing();
            let coarse = event.without_id();
            if self.seen.insert(coarse.clone()) {
                self.order.push(coarse);
            }
        } else {
            self.seen.insert(event.clone());
            self.order.push(event);
        }
    }

    fn collapse_existing(&mut self) {
        self.collapsed = true;
        let old = std::mem::take(&mut self.order);
        self.seen.clear();
        for ev in old {
            let coarse = ev.without_id();
            if self.seen.insert(coarse.clone()) {
                self.order.push(coarse);
            }
        }
    }

    fn collapse_all_types(&mut self) {
        self.collapse_existing();
        for event_type in LiveEventType::ALL {
            let coarse = LiveEventWire::new(event_type, None);
            if self.seen.insert(coarse.clone()) {
                self.order.push(coarse);
            }
        }
    }

    fn into_vec(self) -> Vec<LiveEventWire> {
        self.order
    }
}
