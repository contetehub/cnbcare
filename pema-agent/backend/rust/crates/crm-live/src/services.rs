//! Bundled live services for one API process: bus, publisher, and hub.
//!
//! Mirrors `pema/live/services.py`.

use std::sync::Arc;
use std::time::Duration;

use uuid::Uuid;

use crate::bus::{InMemoryLiveBus, LiveEventBus};
use crate::hub::{HubConfig, LiveHub};
use crate::publisher::{LivePublisher, PublisherConfig};
use crate::redis_bus::RedisLiveBus;
use crate::wire::{channel_name, LiveError};

/// Process-wide live update services stored in Axum application state.
#[derive(Clone)]
pub struct LiveServices {
    pub bus: Arc<dyn LiveEventBus>,
    pub publisher: LivePublisher,
    pub hub: LiveHub,
}

impl LiveServices {
    /// Assemble `LiveServices` around any `LiveEventBus` implementation.
    pub fn new(bus: Arc<dyn LiveEventBus>) -> Self {
        let publisher = LivePublisher::new(Arc::clone(&bus));
        let hub = LiveHub::new(Arc::clone(&bus));
        Self {
            bus,
            publisher,
            hub,
        }
    }

    /// Graceful shutdown: stop the hub and all open SSE streams, then flush pending publications.
    pub async fn close(&self) {
        self.hub.close().await;
        self.publisher.close().await;
    }
}

/// Production wiring backed by Redis pub/sub for a fixed `clinic_id`.
pub fn build_redis_live_services(client: redis::Client, clinic_id: Uuid) -> LiveServices {
    let bus: Arc<dyn LiveEventBus> = Arc::new(RedisLiveBus::from_client(client, clinic_id));
    LiveServices::new(bus)
}

/// Production wiring backed by Redis pub/sub where `clinic_id` is resolved lazily at call time
/// (matching `pema.live.services.build_redis_live_services`).
pub fn build_redis_live_services_with_clinic_resolver<F>(
    client: redis::Client,
    clinic_id_resolver: F,
) -> LiveServices
where
    F: Fn() -> Result<Uuid, LiveError> + Send + Sync + 'static,
{
    let bus: Arc<dyn LiveEventBus> =
        Arc::new(RedisLiveBus::with_channel_resolver(client, move || {
            clinic_id_resolver().map(channel_name)
        }));
    LiveServices::new(bus)
}

/// Process-local wiring backed by `InMemoryLiveBus` (single-process dev mode).
pub fn build_memory_live_services(
    bus: Option<InMemoryLiveBus>,
    debounce: Duration,
    max_per_user: usize,
    max_total: usize,
) -> LiveServices {
    let mem_bus = bus.unwrap_or_default();
    let bus_arc: Arc<dyn LiveEventBus> = Arc::new(mem_bus);
    let publisher = LivePublisher::with_config(
        Arc::clone(&bus_arc),
        PublisherConfig {
            debounce,
            ..PublisherConfig::default()
        },
    );
    let hub = LiveHub::with_config(
        Arc::clone(&bus_arc),
        HubConfig {
            max_per_user,
            max_total,
            reconnect_delays: vec![Duration::from_millis(50)],
            ..HubConfig::default()
        },
    );
    LiveServices {
        bus: bus_arc,
        publisher,
        hub,
    }
}
