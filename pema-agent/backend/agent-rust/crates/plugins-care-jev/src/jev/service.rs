//! The judging service of this plugin as other plugins use it (`ctx.services.judge()`): the key,
//! the model and the day's allowance stay here, behind the [`JudgeService`] contract.

use std::sync::Arc;

use agent_proto::{JudgeService, JudgeUnavailableError};
use async_trait::async_trait;
use serde_json::{Map, Value};

use super::plugin::JevRuntime;

/// [`JudgeService`] backed by the jev runtime.
#[derive(Clone)]
pub struct SharedJudge {
    runtime: Arc<JevRuntime>,
}

impl SharedJudge {
    /// The service of `runtime`.
    pub fn new(runtime: Arc<JevRuntime>) -> Self {
        Self { runtime }
    }
}

#[async_trait]
impl JudgeService for SharedJudge {
    async fn ready(&self) -> bool {
        self.runtime.ready().await
    }

    async fn ask(
        &self,
        states: &[Value],
        questions: &Map<String, Value>,
        timeout_s: f64,
    ) -> Result<Vec<Value>, JudgeUnavailableError> {
        self.runtime.judge(states, questions, timeout_s).await
    }
}
