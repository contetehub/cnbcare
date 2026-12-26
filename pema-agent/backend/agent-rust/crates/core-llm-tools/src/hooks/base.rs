//! Hook points around model and tool calls.
//!
//! `pre_tool` hooks are policy: a hook that fails or times out blocks the tool (fail closed).
//! All other hook points (`pre_model`, `post_model`, `post_tool`) are advisory: a failing or
//! timed-out hook is logged and skipped (fail open).

use std::sync::Arc;
use std::time::Duration;

use agent_proto::{
    AssistantResult, Block, HookContext, HookPipelinePort, LlmRequest, PostModelHook, PostToolHook,
    PreModelHook, PreToolHook, ToolDecision, ToolSpecMeta,
};
use async_trait::async_trait;
use serde_json::Value;

pub const DEFAULT_HOOK_TIMEOUT_S: f64 = 5.0;

#[derive(Debug, Clone)]
pub struct ToolDeny {
    pub hook: String,
    pub reason: String,
}

#[derive(Default, Clone)]
pub struct HookPipeline {
    pub pre_model: Vec<Arc<dyn PreModelHook>>,
    pub post_model: Vec<Arc<dyn PostModelHook>>,
    pub pre_tool: Vec<Arc<dyn PreToolHook>>,
    pub post_tool: Vec<Arc<dyn PostToolHook>>,
}

pub type HookSet = HookPipeline;

impl HookPipeline {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_pre_model(&mut self, hook: Arc<dyn PreModelHook>) -> &mut Self {
        self.pre_model.push(hook);
        self
    }

    pub fn add_post_model(&mut self, hook: Arc<dyn PostModelHook>) -> &mut Self {
        self.post_model.push(hook);
        self
    }

    pub fn add_pre_tool(&mut self, hook: Arc<dyn PreToolHook>) -> &mut Self {
        self.pre_tool.push(hook);
        self
    }

    pub fn add_post_tool(&mut self, hook: Arc<dyn PostToolHook>) -> &mut Self {
        self.post_tool.push(hook);
        self
    }

    pub fn with_pre_model(mut self, hook: Arc<dyn PreModelHook>) -> Self {
        self.pre_model.push(hook);
        self
    }

    pub fn with_post_model(mut self, hook: Arc<dyn PostModelHook>) -> Self {
        self.post_model.push(hook);
        self
    }

    pub fn with_pre_tool(mut self, hook: Arc<dyn PreToolHook>) -> Self {
        self.pre_tool.push(hook);
        self
    }

    pub fn with_post_tool(mut self, hook: Arc<dyn PostToolHook>) -> Self {
        self.post_tool.push(hook);
        self
    }

    /// Runs all `pre_tool` hooks in order.
    ///
    /// Fail-closed: any error or timeout from a `pre_tool` hook denies the tool call.
    pub async fn before_tool(
        &self,
        use_id: &str,
        tool_name: &str,
        mut args: Value,
        spec: &ToolSpecMeta,
        ctx: &HookContext,
    ) -> Result<Value, ToolDeny> {
        for hook in &self.pre_tool {
            let timeout = Duration::from_secs_f64(hook.timeout_s().max(0.001));
            let outcome =
                tokio::time::timeout(timeout, hook.run(use_id, tool_name, &args, spec, ctx)).await;
            match outcome {
                Ok(Ok(ToolDecision::Allow)) => {}
                Ok(Ok(ToolDecision::Rewrite(new_args))) => {
                    args = new_args;
                }
                Ok(Ok(ToolDecision::Deny { reason, hook: h })) => {
                    let hook_name = if h.is_empty() {
                        hook.name().to_string()
                    } else {
                        h
                    };
                    return Err(ToolDeny {
                        reason: format!("{}: {reason}", hook.name()),
                        hook: hook_name,
                    });
                }
                Ok(Err(err)) => {
                    tracing::warn!(
                        hook = hook.name(),
                        tool = tool_name,
                        error = %err,
                        "pre_tool hook failed; tool blocked (fail-closed)"
                    );
                    return Err(ToolDeny {
                        hook: hook.name().to_string(),
                        reason: format!("guard {} failed ({err})", hook.name()),
                    });
                }
                Err(_) => {
                    tracing::warn!(
                        hook = hook.name(),
                        tool = tool_name,
                        timeout_s = hook.timeout_s(),
                        "pre_tool hook timed out; tool blocked (fail-closed)"
                    );
                    return Err(ToolDeny {
                        hook: hook.name().to_string(),
                        reason: format!("guard {} failed (TimeoutError)", hook.name()),
                    });
                }
            }
        }
        Ok(args)
    }

    /// Runs all `post_tool` hooks in order. Fail-open: errors and timeouts are logged and skipped.
    pub async fn after_tool(
        &self,
        use_id: &str,
        tool_name: &str,
        args: &Value,
        spec: Option<&ToolSpecMeta>,
        mut result: Block,
        ctx: &HookContext,
    ) -> Block {
        for hook in &self.post_tool {
            let timeout = Duration::from_secs_f64(hook.timeout_s().max(0.001));
            let fallback = result.clone();
            match tokio::time::timeout(
                timeout,
                hook.run(use_id, tool_name, args, spec, result, ctx),
            )
            .await
            {
                Ok(Ok(updated)) => {
                    result = updated;
                }
                Ok(Err(err)) => {
                    tracing::warn!(
                        hook = hook.name(),
                        error = %err,
                        "post_tool hook failed; skipped"
                    );
                    result = fallback;
                }
                Err(_) => {
                    tracing::warn!(
                        hook = hook.name(),
                        timeout_s = hook.timeout_s(),
                        "post_tool hook timed out; skipped"
                    );
                    result = fallback;
                }
            }
        }
        result
    }
}

#[async_trait]
impl HookPipelinePort for HookPipeline {
    async fn before_model(&self, mut req: LlmRequest, ctx: &HookContext) -> LlmRequest {
        for hook in &self.pre_model {
            let timeout = Duration::from_secs_f64(hook.timeout_s().max(0.001));
            let fallback = req.clone();
            match tokio::time::timeout(timeout, hook.run(req, ctx)).await {
                Ok(Ok(updated)) => {
                    req = updated;
                }
                Ok(Err(err)) => {
                    tracing::warn!(
                        hook = hook.name(),
                        error = %err,
                        "pre_model hook failed; skipped"
                    );
                    req = fallback;
                }
                Err(_) => {
                    tracing::warn!(
                        hook = hook.name(),
                        timeout_s = hook.timeout_s(),
                        "pre_model hook timed out; skipped"
                    );
                    req = fallback;
                }
            }
        }
        req
    }

    async fn after_model(&self, mut res: AssistantResult, ctx: &HookContext) -> AssistantResult {
        for hook in &self.post_model {
            let timeout = Duration::from_secs_f64(hook.timeout_s().max(0.001));
            let fallback = res.clone();
            match tokio::time::timeout(timeout, hook.run(res, ctx)).await {
                Ok(Ok(updated)) => {
                    res = updated;
                }
                Ok(Err(err)) => {
                    tracing::warn!(
                        hook = hook.name(),
                        error = %err,
                        "post_model hook failed; skipped"
                    );
                    res = fallback;
                }
                Err(_) => {
                    tracing::warn!(
                        hook = hook.name(),
                        timeout_s = hook.timeout_s(),
                        "post_model hook timed out; skipped"
                    );
                    res = fallback;
                }
            }
        }
        res
    }
}
