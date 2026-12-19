//! Exponential backoff retry policy for transient model call errors.

use agent_proto::{LoopConfig, ModelError, ModelErrorKind};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub fn is_retryable(kind: ModelErrorKind) -> bool {
    matches!(
        kind,
        ModelErrorKind::RateLimit | ModelErrorKind::Transient | ModelErrorKind::EmptyResponse
    )
}

/// Rate limits, dropped/stalled connections, and empty completions are retried after
/// a pause that doubles each time (`retry_after_s` wins when the provider sends one);
/// any other error fails immediately.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetryPolicy {
    pub max_retries: usize,
    pub base_s: f64,
    pub max_s: f64,
    /// Up to this share `[0.0, 1.0]` is added at random to avoid synchronized retry storms.
    pub jitter: f64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 4,
            base_s: 0.5,
            max_s: 10.0,
            jitter: 0.2,
        }
    }
}

impl RetryPolicy {
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.base_s < 0.0
            || self.max_s < self.base_s
            || !(0.0..=1.0).contains(&self.jitter)
            || !self.base_s.is_finite()
            || !self.max_s.is_finite()
            || !self.jitter.is_finite()
        {
            anyhow::bail!("invalid retry policy");
        }
        Ok(())
    }

    pub fn from_loop_config(cfg: &LoopConfig) -> Self {
        let base_s = if cfg.retry_base_delay_s.is_finite() && cfg.retry_base_delay_s >= 0.0 {
            cfg.retry_base_delay_s
        } else {
            0.5
        };
        let max_s = if cfg.retry_max_delay_s.is_finite() && cfg.retry_max_delay_s >= base_s {
            cfg.retry_max_delay_s
        } else {
            base_s.max(10.0)
        };
        Self {
            max_retries: cfg.retry_max_attempts,
            base_s,
            max_s,
            jitter: 0.2,
        }
    }

    pub fn retries(&self, err: &ModelError) -> bool {
        is_retryable(err.kind)
    }

    /// Computes the pause in seconds before retry attempt `retry` (1-based).
    pub fn delay(&self, retry: usize, err: &ModelError) -> f64 {
        self.delay_with_rand(retry, err, uniform_unit_f64())
    }

    /// Deterministic variant accepting a `rand_unit` value in `[0.0, 1.0]`.
    pub fn delay_with_rand(&self, retry: usize, err: &ModelError, rand_unit: f64) -> f64 {
        if let Some(after) = err.retry_after_s {
            if after.is_finite() && after >= 0.0 {
                return after;
            }
        }
        let exp = retry.saturating_sub(1).min(30) as i32;
        let pause = self.max_s.min(self.base_s * 2.0_f64.powi(exp));
        pause * (1.0 + self.jitter * rand_unit.clamp(0.0, 1.0))
    }
}

fn uniform_unit_f64() -> f64 {
    let bits = (Uuid::new_v4().as_u128() as u64) >> 11;
    (bits as f64) * (1.0 / ((1u64 << 53) as f64))
}
