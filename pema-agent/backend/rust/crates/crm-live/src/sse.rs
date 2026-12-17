//! Axum SSE response builder matching `pema/live/sse.py` and `pema/api/routers/live.py`.
//!
//! Wire format guarantees (100% compatible with `frontend/src/lib/live/live-connection.ts`):
//! - Content-Type: `text/event-stream`
//! - Headers: `Cache-Control: no-cache, no-transform` and `X-Accel-Buffering: no`
//! - Initial frame: `retry: 3000\n\n`
//! - Event frames: default `message` event (`data: {"type":"...","id":...}\n\n`, no `event:` line)
//! - Keep-alive comment frame: `: keep-alive\n\n` every `KEEPALIVE_INTERVAL` (15s)
//! - Periodic re-authorization every `RECHECK_INTERVAL` (15s); returns `None` -> ends stream (fail closed)
//! - SEC-55 timing invariant: events the user may not read write NOTHING and never trigger a keep-alive early.

use std::convert::Infallible;
use std::future::Future;
use std::time::{Duration, Instant};

use axum::http::header::{self, HeaderName, HeaderValue};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use futures::Stream;

use crate::hub::{BatchOutcome, LiveSubscription, MAX_PENDING_KEYS};
use crate::wire::{encode_event, LiveEventWire, StreamAccess};

/// Keep-alive comment interval (`KEEPALIVE_S = 15.0`).
pub const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
/// Session / RBAC re-authorization interval (`RECHECK_S = 15.0`).
pub const RECHECK_INTERVAL: Duration = Duration::from_secs(15);
/// Browser `EventSource` retry hint in milliseconds (`RETRY_MS = 3000`).
pub const RETRY_MS: u64 = 3000;
/// Keep-alive SSE comment payload (`: keep-alive\n\n`).
pub const KEEPALIVE_COMMENT: &str = "keep-alive";
/// Wait timeout when checking whether the live hub is available (`BUS_WAIT_S = 2.0`).
pub const BUS_WAIT_TIMEOUT: Duration = Duration::from_secs(2);

/// Vietnamese user-facing message for 503 when the live bus is unavailable (`live.py`).
pub const UNAVAILABLE_MESSAGE: &str =
    "Cập nhật trực tiếp tạm thời không dùng được. Màn hình sẽ tự tải lại theo chu kỳ.";
/// Vietnamese user-facing message for 429 when stream quota is exceeded (`live.py`).
pub const TOO_MANY_MESSAGE: &str =
    "Đã mở quá nhiều luồng cập nhật. Hãy đóng bớt các tab khác.";

/// Tuning options for `build_live_sse_response_with_config`.
#[derive(Debug, Clone, Copy)]
pub struct SseConfig {
    pub keepalive: Duration,
    pub recheck: Duration,
    pub retry_ms: u64,
    pub max_pending_keys: usize,
}

impl Default for SseConfig {
    fn default() -> Self {
        Self {
            keepalive: KEEPALIVE_INTERVAL,
            recheck: RECHECK_INTERVAL,
            retry_ms: RETRY_MS,
            max_pending_keys: MAX_PENDING_KEYS,
        }
    }
}

/// Format a `LiveEventWire` into the exact SSE `data:` frame emitted by `sse.py`.
pub fn format_sse_frame(event: &LiveEventWire) -> String {
    format!("data: {}\n\n", encode_event(event))
}

/// Build the underlying SSE `Event` stream for one authenticated staff subscription.
///
/// The stream releases its `LiveSubscription` slot automatically when it finishes
/// or when the HTTP client disconnects and drops the response body.
pub fn build_live_sse_stream<F, Fut>(
    mut subscription: LiveSubscription,
    initial_access: StreamAccess,
    refresh_access: F,
    config: SseConfig,
) -> impl Stream<Item = Result<Event, Infallible>> + Send + 'static
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Option<StreamAccess>> + Send + 'static,
{
    async_stream::stream! {
        let mut current = initial_access;
        let mut last_check = Instant::now();
        let mut last_write = last_check;

        // First frame: `retry: 3000\n\n` (matches `sse.py`).
        yield Ok(Event::default().retry(Duration::from_millis(config.retry_ms)));

        let recheck_threshold = config.recheck.mul_f64(0.9);
        let keepalive_threshold = config.keepalive.saturating_sub(Duration::from_millis(10));

        loop {
            if subscription.is_closed() {
                break;
            }

            // SEC-55: wait only for what remains of the keep-alive (and recheck) window.
            // Events this user may not read write nothing to the wire.
            let keepalive_remaining = config.keepalive.saturating_sub(last_write.elapsed());
            let recheck_remaining = config.recheck.saturating_sub(last_check.elapsed());
            let wait_for = keepalive_remaining
                .min(recheck_remaining)
                .max(Duration::from_millis(50));

            let batch = match subscription.next_batch(wait_for, config.max_pending_keys).await {
                BatchOutcome::Events(events) => events,
                BatchOutcome::Timeout => Vec::new(),
                BatchOutcome::Closed => break,
            };

            if subscription.is_closed() {
                break;
            }

            if last_check.elapsed() >= recheck_threshold {
                last_check = Instant::now();
                match refresh_access().await {
                    Some(refreshed) => current = refreshed,
                    None => break,
                }
            }

            for event in batch {
                if let Some(visible) = current.filter(&event) {
                    last_write = Instant::now();
                    yield Ok(Event::default().data(encode_event(&visible)));
                }
            }

            if last_write.elapsed() >= keepalive_threshold {
                last_write = Instant::now();
                yield Ok(Event::default().comment(KEEPALIVE_COMMENT));
            }
        }

        subscription.close();
    }
}

/// Build an Axum `Response` for `GET /api/v1/events` with default `SseConfig`.
///
/// Sets `Content-Type: text/event-stream`, `Cache-Control: no-cache, no-transform`,
/// and `X-Accel-Buffering: no`, matching `pema/live/sse.py` and `pema/api/routers/live.py`.
pub fn build_live_sse_response<F, Fut>(
    subscription: LiveSubscription,
    initial_access: StreamAccess,
    refresh_access: F,
) -> Response
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Option<StreamAccess>> + Send + 'static,
{
    build_live_sse_response_with_config(
        subscription,
        initial_access,
        refresh_access,
        SseConfig::default(),
    )
}

/// Build an Axum `Response` for `GET /api/v1/events` with custom `SseConfig`.
pub fn build_live_sse_response_with_config<F, Fut>(
    subscription: LiveSubscription,
    initial_access: StreamAccess,
    refresh_access: F,
    config: SseConfig,
) -> Response
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Option<StreamAccess>> + Send + 'static,
{
    let stream = build_live_sse_stream(subscription, initial_access, refresh_access, config);
    let mut response = Sse::new(stream).into_response();

    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-transform"),
    );
    headers.insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );

    response
}
