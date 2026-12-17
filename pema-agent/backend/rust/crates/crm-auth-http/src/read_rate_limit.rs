//! In-memory fixed-window rate limiters for login, staff picker reads, and the agent gateway.
//!
//! 1:1 Rust port of `pema/api/read_rate_limit.py`, the login limiter in
//! `pema/api/dashboard_auth.py`, and the gateway call / person-write / JTI replay guards in
//! `pema/api/agent_gateway_auth.py`.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use uuid::Uuid;

use crm_contracts::{DomainError, DomainResult, ErrorCode};

/// Per-user budget for cheap read pickers (e.g. `GET /staff/assignable`).
pub const STAFF_LIST_MAX_PER_MINUTE: usize = 60;
/// Login / password / admin-user mutation attempts per minute per key.
pub const LOGIN_MAX_ATTEMPTS: usize = 5;
/// Standard fixed window length in milliseconds (1 minute).
pub const WINDOW_MS: u64 = 60_000;
/// Sweep expired buckets only once the map grows past this many keys.
pub const PRUNE_THRESHOLD: usize = 500;

/// Global agent-gateway budget per minute across all routes.
pub const GATEWAY_ALL_PER_MINUTE: usize = 300;
/// Agent-gateway write budget per chat person `(channel, external_id)` per hour.
pub const GATEWAY_WRITES_PER_HOUR: usize = 10;
/// Agent-gateway write window in milliseconds (1 hour).
pub const GATEWAY_WRITE_WINDOW_MS: u64 = 3_600_000;
/// Sweep expired `jti` replay entries once the map grows past this many keys.
pub const SEEN_JTI_PRUNE_AT: usize = 5_000;

/// Vietnamese message returned when a chat person exceeds `GATEWAY_WRITES_PER_HOUR`.
pub const PERSON_WRITE_RATE_LIMITED_MESSAGE: &str =
    "Người này đã thay đổi quá nhiều lần trong một giờ.";

/// Vietnamese message returned when a staff picker read exceeds `STAFF_LIST_MAX_PER_MINUTE`.
pub const READ_RATE_LIMITED_MESSAGE: &str = "Gửi quá nhiều yêu cầu. Vui lòng thử lại sau ít giây.";

/// Process-local monotonic fixed-window rate limiter with lazy expired-bucket pruning.
#[derive(Debug)]
pub struct FixedWindowLimiter {
    max_hits: usize,
    window: Duration,
    prune_threshold: usize,
    buckets: Mutex<HashMap<String, (usize, Instant)>>,
}

impl FixedWindowLimiter {
    /// Create a fixed-window limiter with default `PRUNE_THRESHOLD` (500).
    pub fn new(max_hits: usize, window: Duration) -> Self {
        Self::with_prune_threshold(max_hits, window, PRUNE_THRESHOLD)
    }

    /// Create a fixed-window limiter with a custom `prune_threshold`.
    pub fn with_prune_threshold(max_hits: usize, window: Duration, prune_threshold: usize) -> Self {
        Self {
            max_hits,
            window,
            prune_threshold,
            buckets: Mutex::new(HashMap::new()),
        }
    }

    /// Returns `true` if `key` is within budget for the current window, `false` otherwise.
    pub fn allow(&self, key: &str) -> bool {
        let now = Instant::now();
        let mut buckets = self
            .buckets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if buckets.len() > self.prune_threshold {
            buckets.retain(|_, (_, reset_at)| now < *reset_at);
        }
        match buckets.get_mut(key) {
            Some((count, reset_at)) if now < *reset_at => {
                *count = count.saturating_add(1);
                *count <= self.max_hits
            }
            _ => {
                buckets.insert(key.to_string(), (1, now + self.window));
                1 <= self.max_hits
            }
        }
    }

    /// Remove a single bucket (e.g. after a successful login or password change).
    pub fn clear(&self, key: &str) {
        let mut buckets = self
            .buckets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        buckets.remove(key);
    }

    /// Number of active/tracked buckets currently in memory.
    pub fn bucket_count(&self) -> usize {
        let buckets = self
            .buckets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        buckets.len()
    }

    /// Drop every bucket.
    pub fn reset(&self) {
        let mut buckets = self
            .buckets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        buckets.clear();
    }
}

/// Login, password-change, and owner admin-user rate limiter (5 attempts / minute / key).
#[derive(Debug)]
pub struct LoginRateLimiter {
    inner: FixedWindowLimiter,
}

impl Default for LoginRateLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl LoginRateLimiter {
    pub fn new() -> Self {
        Self {
            inner: FixedWindowLimiter::new(LOGIN_MAX_ATTEMPTS, Duration::from_millis(WINDOW_MS)),
        }
    }

    pub fn allow(&self, key: &str) -> bool {
        self.inner.allow(key)
    }

    pub fn clear(&self, key: &str) {
        self.inner.clear(key);
    }

    pub fn bucket_count(&self) -> usize {
        self.inner.bucket_count()
    }

    pub fn reset(&self) {
        self.inner.reset();
    }
}

/// Per-user read rate limiter for cheap picker routes (60 requests / minute / user).
#[derive(Debug)]
pub struct ReadRateLimiter {
    inner: FixedWindowLimiter,
}

impl Default for ReadRateLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl ReadRateLimiter {
    pub fn new() -> Self {
        Self {
            inner: FixedWindowLimiter::new(
                STAFF_LIST_MAX_PER_MINUTE,
                Duration::from_millis(WINDOW_MS),
            ),
        }
    }

    pub fn allow(&self, key: &str) -> bool {
        self.inner.allow(key)
    }

    /// Enforce the staff-list read budget for `user_id`, returning HTTP 429 on overflow.
    pub fn check_staff_list(&self, user_id: Uuid) -> DomainResult<()> {
        if !self.inner.allow(&user_id.to_string()) {
            return Err(DomainError::new(
                ErrorCode::RateLimited,
                READ_RATE_LIMITED_MESSAGE,
            ));
        }
        Ok(())
    }

    pub fn bucket_count(&self) -> usize {
        self.inner.bucket_count()
    }

    pub fn reset(&self) {
        self.inner.reset();
    }
}

/// Agent-gateway rate limits and in-memory `jti` replay cache (L2).
///
/// Tracks:
/// - `GATEWAY_ALL_PER_MINUTE` (300/min) global calls to `/api/v1/agent-gateway/*`
/// - `GATEWAY_WRITES_PER_HOUR` (10/hr) writes per chat person `(channel, external_id)`
/// - `seen_jti` replay table keeping each used `jti` until `exp + leeway`
#[derive(Debug)]
pub struct GatewayWriteLimiter {
    all_calls: FixedWindowLimiter,
    person_writes: FixedWindowLimiter,
    seen_jti: Mutex<HashMap<String, i64>>,
}

impl Default for GatewayWriteLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl GatewayWriteLimiter {
    pub fn new() -> Self {
        Self {
            all_calls: FixedWindowLimiter::new(
                GATEWAY_ALL_PER_MINUTE,
                Duration::from_millis(WINDOW_MS),
            ),
            person_writes: FixedWindowLimiter::new(
                GATEWAY_WRITES_PER_HOUR,
                Duration::from_millis(GATEWAY_WRITE_WINDOW_MS),
            ),
            seen_jti: Mutex::new(HashMap::new()),
        }
    }

    /// Count one call against the global `/api/v1/agent-gateway` per-minute budget.
    pub fn allow_gateway_call(&self) -> bool {
        self.all_calls.allow("all")
    }

    /// Count one write for `(channel, external_id)` against the hourly per-person budget.
    pub fn count_person_write(&self, channel: &str, external_id: &str) -> DomainResult<()> {
        let key = format!("{channel}\0{external_id}");
        if !self.person_writes.allow(&key) {
            return Err(DomainError::new(
                ErrorCode::RateLimited,
                PERSON_WRITE_RATE_LIMITED_MESSAGE,
            ));
        }
        Ok(())
    }

    /// Record `jti` as consumed until `expires_ts + leeway_secs`.
    ///
    /// Returns `true` on first use, `false` if this `jti` was already seen and has not expired.
    pub fn record_jti_first_use(
        &self,
        jti: &str,
        expires_ts: i64,
        now_ts: i64,
        leeway_secs: i64,
    ) -> bool {
        let mut seen = self
            .seen_jti
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if seen.len() > SEEN_JTI_PRUNE_AT {
            seen.retain(|_, exp| *exp >= now_ts);
        }
        if seen.get(jti).copied().is_some_and(|exp| exp >= now_ts) {
            return false;
        }
        seen.insert(jti.to_string(), expires_ts.saturating_add(leeway_secs));
        true
    }

    /// Clear all gateway rate-limit buckets and the `jti` replay cache.
    pub fn reset(&self) {
        self.all_calls.reset();
        self.person_writes.reset();
        let mut seen = self
            .seen_jti
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        seen.clear();
    }
}
