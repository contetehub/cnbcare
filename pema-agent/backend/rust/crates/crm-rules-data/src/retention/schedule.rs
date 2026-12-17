//! Periodic background retention loop (`start_retention_loop`).
//!
//! Ported 1:1 from `pema/retention/schedule.py`.

use std::time::Duration;

use tokio::task::JoinHandle;

use crate::retention::runner::RetentionRunner;

/// Default delay before the first pass after startup (60 seconds).
pub const DEFAULT_INITIAL_DELAY_SECONDS: u64 = 60;

/// Start the periodic retention loop; returns `None` when `interval_seconds == 0` (disabled).
///
/// The returned [`JoinHandle`] can be aborted on graceful shutdown.
pub fn start_retention_loop(
    runner: RetentionRunner,
    interval_seconds: u64,
    initial_delay_seconds: Option<u64>,
) -> Option<JoinHandle<()>> {
    if interval_seconds == 0 {
        let scope_names: Vec<&str> = runner.scopes().iter().map(|s| s.as_str()).collect();
        tracing::info!(scopes = ?scope_names, "periodic retention is off");
        return None;
    }

    let initial_delay = Duration::from_secs(
        initial_delay_seconds.unwrap_or(DEFAULT_INITIAL_DELAY_SECONDS),
    );
    let interval = Duration::from_secs(interval_seconds);

    let handle = tokio::spawn(async move {
        tokio::time::sleep(initial_delay).await;
        loop {
            let reports = runner.run_all(false).await;
            let failed = reports.iter().filter(|r| !r.failed.is_empty()).count();
            if failed > 0 {
                tracing::warn!(
                    runs = reports.len(),
                    failed,
                    "retention pass finished with failures"
                );
            }
            tokio::time::sleep(interval).await;
        }
    });

    Some(handle)
}
