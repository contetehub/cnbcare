//! Live event bus trait (`LiveEventBus` / `BusListener`) and process-local `InMemoryLiveBus`.
//!
//! Mirrors `pema/live/bus.py`.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::broadcast;

use crate::wire::{LiveError, LiveEventWire};

/// One active subscription to the live event bus.
///
/// `next_event` returns `Err(LiveError::BusDisconnected)` (or another `LiveError`)
/// when the underlying connection breaks; the hub then closes open SSE streams
/// and reconnects with backoff.
#[async_trait]
pub trait BusListener: Send {
    /// Wait for the next valid `LiveEventWire` from the bus.
    ///
    /// Implementations should be cancel-safe so `LiveHub` can race this
    /// against shutdown signals using `tokio::select!`.
    async fn next_event(&mut self) -> Result<LiveEventWire, LiveError>;

    /// Gracefully close the listener connection.
    async fn close(self: Box<Self>) {}
}

/// Transport port connecting event publishers to `LiveHub` consumers.
#[async_trait]
pub trait LiveEventBus: Send + Sync {
    /// Publish a single event to the clinic live channel.
    async fn publish(&self, event: LiveEventWire) -> Result<(), LiveError>;

    /// Open a subscription to the clinic live channel.
    ///
    /// Returns only once the subscription is active, so events published afterwards are observed.
    async fn listen(&self) -> Result<Box<dyn BusListener>, LiveError>;
}

#[derive(Debug, Clone)]
enum InMemoryFrame {
    Event(LiveEventWire),
    BreakListeners,
}

/// Process-local live bus for single-process development runs without Redis.
///
/// Mirrors `InMemoryLiveEventBus` in `pema/live/bus.py`.
#[derive(Clone)]
pub struct InMemoryLiveBus {
    inner: Arc<InMemoryBusInner>,
}

struct InMemoryBusInner {
    tx: broadcast::Sender<InMemoryFrame>,
    fail_publish: AtomicBool,
    fail_listen: AtomicBool,
    listeners_opened: AtomicUsize,
}

impl Default for InMemoryLiveBus {
    fn default() -> Self {
        Self::new(512)
    }
}

impl InMemoryLiveBus {
    /// Create a new process-local live bus with the given internal broadcast capacity.
    pub fn new(capacity: usize) -> Self {
        let (tx, _rx) = broadcast::channel(capacity.max(16));
        Self {
            inner: Arc::new(InMemoryBusInner {
                tx,
                fail_publish: AtomicBool::new(false),
                fail_listen: AtomicBool::new(false),
                listeners_opened: AtomicUsize::new(0),
            }),
        }
    }

    pub fn set_fail_publish(&self, fail: bool) {
        self.inner.fail_publish.store(fail, Ordering::Relaxed);
    }

    pub fn set_fail_listen(&self, fail: bool) {
        self.inner.fail_listen.store(fail, Ordering::Relaxed);
    }

    /// Force every open listener to disconnect on its next read (simulates Redis outage).
    pub fn break_listeners(&self) {
        let _ = self.inner.tx.send(InMemoryFrame::BreakListeners);
    }

    pub fn listener_count(&self) -> usize {
        self.inner.tx.receiver_count()
    }

    pub fn listeners_opened(&self) -> usize {
        self.inner.listeners_opened.load(Ordering::Relaxed)
    }
}

#[async_trait]
impl LiveEventBus for InMemoryLiveBus {
    async fn publish(&self, event: LiveEventWire) -> Result<(), LiveError> {
        if self.inner.fail_publish.load(Ordering::Relaxed) {
            return Err(LiveError::BusUnavailable("in-memory bus is down".into()));
        }
        let _ = self.inner.tx.send(InMemoryFrame::Event(event));
        Ok(())
    }

    async fn listen(&self) -> Result<Box<dyn BusListener>, LiveError> {
        if self.inner.fail_listen.load(Ordering::Relaxed) {
            return Err(LiveError::BusUnavailable("in-memory bus is down".into()));
        }
        let rx = self.inner.tx.subscribe();
        self.inner.listeners_opened.fetch_add(1, Ordering::Relaxed);
        Ok(Box::new(InMemoryListener { rx }))
    }
}

struct InMemoryListener {
    rx: broadcast::Receiver<InMemoryFrame>,
}

#[async_trait]
impl BusListener for InMemoryListener {
    async fn next_event(&mut self) -> Result<LiveEventWire, LiveError> {
        loop {
            match self.rx.recv().await {
                Ok(InMemoryFrame::Event(event)) => return Ok(event),
                Ok(InMemoryFrame::BreakListeners) => return Err(LiveError::BusDisconnected),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => {
                    return Err(LiveError::BusDisconnected);
                }
            }
        }
    }
}
