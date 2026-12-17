//! Coalescing, non-blocking publisher for live events.
//!
//! Mirrors `pema/live/publisher.py`:
//! - Business code calls `emit(event_type, entity_id)` AFTER its DB transaction commits.
//! - `emit` is synchronous, cheap, and never fails the caller.
//! - Distinct `(type, id)` pairs arriving within `DEBOUNCE_WINDOW` (200ms) are sent once.
//! - Publish failures are rate-limited to one warning every `LOG_EVERY` (30s) and never log PII.

use std::collections::HashSet;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::bus::LiveEventBus;
use crate::wire::{LiveEventType, LiveEventWire};

/// Same `(type, id)` within this window is coalesced and published once.
pub const DEBOUNCE_WINDOW: Duration = Duration::from_millis(200);
/// Maximum duration allowed for a single `PUBLISH` call so a hanging bus cannot pile up tasks.
pub const PUBLISH_TIMEOUT: Duration = Duration::from_secs(2);
/// A broken bus is logged at most once per this interval.
pub const LOG_EVERY: Duration = Duration::from_secs(30);

/// Configuration for `LivePublisher`.
#[derive(Debug, Clone, Copy)]
pub struct PublisherConfig {
    pub debounce: Duration,
    pub publish_timeout: Duration,
    pub log_every: Duration,
}

impl Default for PublisherConfig {
    fn default() -> Self {
        Self {
            debounce: DEBOUNCE_WINDOW,
            publish_timeout: PUBLISH_TIMEOUT,
            log_every: LOG_EVERY,
        }
    }
}

/// Coalescing publisher that batches rapid mutations before publishing to the live bus.
#[derive(Clone)]
pub struct LivePublisher {
    inner: Arc<LivePublisherInner>,
}

struct LivePublisherInner {
    bus: Arc<dyn LiveEventBus>,
    config: PublisherConfig,
    state: StdMutex<PublisherState>,
    in_flight: AsyncMutex<Vec<JoinHandle<()>>>,
}

struct PublisherState {
    pending: Vec<LiveEventWire>,
    pending_set: HashSet<LiveEventWire>,
    timer_armed: bool,
    closed: bool,
    last_logged: Option<Instant>,
}

impl LivePublisher {
    /// Create a `LivePublisher` with default timing constants.
    pub fn new(bus: Arc<dyn LiveEventBus>) -> Self {
        Self::with_config(bus, PublisherConfig::default())
    }

    /// Create a `LivePublisher` with custom configuration.
    pub fn with_config(bus: Arc<dyn LiveEventBus>, config: PublisherConfig) -> Self {
        Self {
            inner: Arc::new(LivePublisherInner {
                bus,
                config,
                state: StdMutex::new(PublisherState {
                    pending: Vec::new(),
                    pending_set: HashSet::new(),
                    timer_armed: false,
                    closed: false,
                    last_logged: None,
                }),
                in_flight: AsyncMutex::new(Vec::new()),
            }),
        }
    }

    /// Record a live event to be published after the debounce window.
    ///
    /// Synchronous, cheap, and never fails. If called outside a Tokio runtime,
    /// the event is silently dropped (matching `publisher.py`).
    pub fn emit(&self, event_type: LiveEventType, entity_id: Option<Uuid>) {
        let event = LiveEventWire::new(event_type, entity_id);
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };

        let should_arm = {
            let mut state = match self.inner.state.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            if state.closed || !state.pending_set.insert(event.clone()) {
                return;
            }
            state.pending.push(event);
            if state.timer_armed {
                false
            } else {
                state.timer_armed = true;
                true
            }
        };

        if should_arm {
            let inner = Arc::clone(&self.inner);
            let task = handle.spawn(async move {
                if !inner.config.debounce.is_zero() {
                    tokio::time::sleep(inner.config.debounce).await;
                }
                inner.flush_pending().await;
            });

            let inner_track = Arc::clone(&self.inner);
            handle.spawn(async move {
                let mut tasks = inner_track.in_flight.lock().await;
                tasks.retain(|h| !h.is_finished());
                tasks.push(task);
            });
        }
    }

    /// Flush all currently pending events immediately.
    pub async fn flush(&self) {
        self.inner.flush_pending().await;
    }

    /// Flush remaining pending events and wait for all in-flight publish tasks (graceful shutdown).
    pub async fn close(&self) {
        {
            let mut state = match self.inner.state.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            state.closed = true;
        }

        self.inner.flush_pending().await;

        let tasks = {
            let mut guard = self.inner.in_flight.lock().await;
            std::mem::take(&mut *guard)
        };
        for task in tasks {
            let _ = task.await;
        }
    }
}

impl LivePublisherInner {
    async fn flush_pending(&self) {
        let batch = {
            let mut state = match self.state.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            state.timer_armed = false;
            state.pending_set.clear();
            std::mem::take(&mut state.pending)
        };

        for event in batch {
            self.publish_one(event).await;
        }
    }

    async fn publish_one(&self, event: LiveEventWire) {
        let event_type = event.event_type;
        match tokio::time::timeout(self.config.publish_timeout, self.bus.publish(event)).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => self.report_error(event_type, &err.to_string()),
            Err(_) => self.report_error(event_type, "publish timed out"),
        }
    }

    fn report_error(&self, event_type: LiveEventType, err: &str) {
        let should_log = {
            let mut state = match self.state.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            let now = Instant::now();
            match state.last_logged {
                Some(prev) if now.duration_since(prev) < self.config.log_every => false,
                _ => {
                    state.last_logged = Some(now);
                    true
                }
            }
        };

        if should_log {
            tracing::warn!(
                event_type = event_type.as_str(),
                err = err,
                "live event not published"
            );
        }
    }
}
