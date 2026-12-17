//! CRM live updates over Redis pub/sub and Axum Server-Sent Events (SSE).
//!
//! 1:1 Rust port of `pema/live/{bus,redis_bus,hub,publisher,services,sse}.py`
//! compatible with `frontend/src/lib/live/live-connection.ts` and `live-types.ts`.

pub mod bus;
pub mod hub;
pub mod publisher;
pub mod redis_bus;
pub mod services;
pub mod sse;
pub mod wire;

pub use bus::{BusListener, InMemoryLiveBus, LiveEventBus};
pub use hub::{
    BatchOutcome, HubConfig, HubMessage, LiveHub, LiveSubscription, DEFAULT_BROADCAST_CAPACITY,
    MAX_PENDING_KEYS, MAX_STREAMS_PER_USER, MAX_STREAMS_TOTAL, RECONNECT_DELAYS,
};
pub use publisher::{
    LivePublisher, PublisherConfig, DEBOUNCE_WINDOW, LOG_EVERY, PUBLISH_TIMEOUT,
};
pub use redis_bus::RedisLiveBus;
pub use services::{
    build_memory_live_services, build_redis_live_services,
    build_redis_live_services_with_clinic_resolver, LiveServices,
};
pub use sse::{
    build_live_sse_response, build_live_sse_response_with_config, build_live_sse_stream,
    format_sse_frame, SseConfig, BUS_WAIT_TIMEOUT, KEEPALIVE_COMMENT, KEEPALIVE_INTERVAL,
    RECHECK_INTERVAL, RETRY_MS, TOO_MANY_MESSAGE, UNAVAILABLE_MESSAGE,
};
pub use wire::{
    channel_name, decode_event, encode_event, LiveError, LiveEventType, LiveEventWire,
    StreamAccess, StreamLimitScope, TooManyStreamsError, CHANNEL_PREFIX,
};
