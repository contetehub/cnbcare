//! Executes the tool calls of one model reply with concurrency limits, per-tool timeouts,
//! pre/post hook pipelines, result truncation, and detail size bounding.

use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_proto::{
    Block, HookContext, ToolContext, ToolExecutionResult, ToolExecutorPort, ToolHandler,
    ToolSchema, ToolSpecMeta, TurnObserver,
};
use async_trait::async_trait;
use futures::future::join_all;
use serde_json::{json, Map, Value};
use tokio::sync::Semaphore;

use crate::hooks::HookPipeline;
use crate::tools::registry::ToolRegistry;

pub const ERROR_TEXT_LIMIT: usize = 300;
pub const DEFAULT_MAX_PARALLEL: usize = 4;
pub const DEFAULT_MAX_CALLS_PER_STEP: usize = 8;
/// Longest JSON of a tool's `detail` kept in the trace; longer payloads are replaced by their size.
pub const MAX_DETAIL_CHARS: usize = 2_000;

struct ToolCallItem {
    id: String,
    name: String,
    args: Value,
    raw_args: Option<String>,
}

pub struct ToolExecutor {
    tools: Arc<ToolRegistry>,
    hooks: Arc<HookPipeline>,
    max_parallel_tools: usize,
    max_tool_calls_per_step: usize,
}

impl ToolExecutor {
    pub fn new(
        tools: Arc<ToolRegistry>,
        hooks: Arc<HookPipeline>,
        max_parallel_tools: usize,
        max_tool_calls_per_step: usize,
    ) -> anyhow::Result<Self> {
        if max_parallel_tools < 1 || max_tool_calls_per_step < 1 {
            anyhow::bail!("max_parallel_tools and max_tool_calls_per_step must be at least 1");
        }
        Ok(Self {
            tools,
            hooks,
            max_parallel_tools,
            max_tool_calls_per_step,
        })
    }

    pub fn with_defaults(tools: Arc<ToolRegistry>, hooks: Arc<HookPipeline>) -> Self {
        Self {
            tools,
            hooks,
            max_parallel_tools: DEFAULT_MAX_PARALLEL,
            max_tool_calls_per_step: DEFAULT_MAX_CALLS_PER_STEP,
        }
    }

    pub async fn execute_with_observer(
        &self,
        calls: &[Block],
        ctx: &ToolContext,
        hook_ctx: &HookContext,
        allowed: Option<&[String]>,
        observer: Option<&dyn TurnObserver>,
    ) -> Vec<ToolExecutionResult> {
        let mut items = Vec::new();
        for block in calls {
            if let Block::ToolUse {
                id,
                name,
                args,
                raw_args,
                ..
            } = block
            {
                items.push(ToolCallItem {
                    id: id.clone(),
                    name: name.clone(),
                    args: args.clone(),
                    raw_args: raw_args.clone(),
                });
            }
        }

        let split_at = items.len().min(self.max_tool_calls_per_step);
        let refused = items.split_off(split_at);
        let accepted = items;

        let mut results = Vec::with_capacity(accepted.len() + refused.len());
        let semaphore = Arc::new(Semaphore::new(self.max_parallel_tools));

        for batch in self.partition_batches(accepted, allowed) {
            if let Some(obs) = observer {
                for item in &batch {
                    obs.tool_start(&item.name, &item.args);
                }
            }

            let batch_results = if batch.len() == 1 {
                let item = batch.into_iter().next().expect("non-empty batch");
                let permit = semaphore
                    .clone()
                    .acquire_owned()
                    .await
                    .expect("semaphore open");
                let res = self.run_one(item, ctx, hook_ctx, allowed).await;
                drop(permit);
                vec![res]
            } else {
                let futs = batch.into_iter().map(|item| {
                    let sem = semaphore.clone();
                    async move {
                        let permit = sem.acquire_owned().await.expect("semaphore open");
                        let res = self.run_one(item, ctx, hook_ctx, allowed).await;
                        drop(permit);
                        res
                    }
                });
                join_all(futs).await
            };

            if let Some(obs) = observer {
                for res in &batch_results {
                    obs.tool_end(&res.name, res.is_error);
                }
            }
            results.extend(batch_results);
        }

        for item in refused {
            let block = error_block(
                &item.id,
                &item.name,
                format!(
                    "Too many tool calls in one step: at most {}. Call it again later.",
                    self.max_tool_calls_per_step
                ),
            );
            if let Some(obs) = observer {
                obs.tool_end(&item.name, true);
            }
            results.push(ToolExecutionResult {
                tool_use_id: item.id,
                name: item.name,
                block,
                duration_s: 0.0,
                is_error: true,
                blocked_by: None,
                detail: Value::Object(Map::new()),
            });
        }

        results
    }

    /// Consecutive read-only calls share a parallel batch; every other call runs alone in order.
    fn partition_batches(
        &self,
        items: Vec<ToolCallItem>,
        allowed: Option<&[String]>,
    ) -> Vec<Vec<ToolCallItem>> {
        let mut batches: Vec<Vec<ToolCallItem>> = Vec::new();
        let mut prev_read_only = false;

        for item in items {
            let parallel = self.is_allowed(&item.name, allowed)
                && self
                    .tools
                    .get(&item.name)
                    .is_some_and(|h| h.spec().read_only);
            if parallel && prev_read_only {
                if let Some(last) = batches.last_mut() {
                    last.push(item);
                } else {
                    batches.push(vec![item]);
                }
            } else {
                batches.push(vec![item]);
            }
            prev_read_only = parallel;
        }
        batches
    }

    fn is_allowed(&self, name: &str, allowed: Option<&[String]>) -> bool {
        match allowed {
            None => true,
            Some(list) => list.iter().any(|n| n == name),
        }
    }

    async fn run_one(
        &self,
        item: ToolCallItem,
        ctx: &ToolContext,
        hook_ctx: &HookContext,
        allowed: Option<&[String]>,
    ) -> ToolExecutionResult {
        let started = Instant::now();
        let handler = if self.is_allowed(&item.name, allowed) {
            self.tools.get(&item.name)
        } else {
            None
        };
        let spec_meta = handler.as_ref().map(|h| h.spec().clone());

        let (raw_block, effective_args, blocked_by, detail) =
            self.checked_run(&item, handler, ctx, hook_ctx).await;

        let final_block = self
            .hooks
            .after_tool(
                &item.id,
                &item.name,
                &effective_args,
                spec_meta.as_ref(),
                raw_block,
                hook_ctx,
            )
            .await;

        let is_error = match &final_block {
            Block::ToolResult { is_error, .. } => *is_error,
            _ => false,
        };

        ToolExecutionResult {
            tool_use_id: item.id,
            name: item.name,
            block: final_block,
            duration_s: started.elapsed().as_secs_f64(),
            is_error,
            blocked_by,
            detail,
        }
    }

    async fn checked_run(
        &self,
        item: &ToolCallItem,
        handler: Option<Arc<dyn ToolHandler>>,
        ctx: &ToolContext,
        hook_ctx: &HookContext,
    ) -> (Block, Value, Option<String>, Value) {
        let Some(handler) = handler else {
            return (
                error_block(&item.id, &item.name, format!("Unknown tool: {}", item.name)),
                item.args.clone(),
                None,
                Value::Object(Map::new()),
            );
        };
        if item.raw_args.is_some() || !item.args.is_object() {
            return (
                error_block(
                    &item.id,
                    &item.name,
                    "Arguments are not valid JSON: send a JSON object.".to_string(),
                ),
                item.args.clone(),
                None,
                Value::Object(Map::new()),
            );
        }

        let spec = handler.spec();
        let effective_args = match self
            .hooks
            .before_tool(&item.id, &item.name, item.args.clone(), spec, hook_ctx)
            .await
        {
            Ok(args) => args,
            Err(deny) => {
                return (
                    error_block(&item.id, &item.name, format!("blocked by {}", deny.reason)),
                    item.args.clone(),
                    Some(deny.hook),
                    Value::Object(Map::new()),
                );
            }
        };

        if !effective_args.is_object() {
            return (
                error_block(
                    &item.id,
                    &item.name,
                    "Arguments are not valid JSON: send a JSON object.".to_string(),
                ),
                effective_args,
                None,
                Value::Object(Map::new()),
            );
        }

        let timeout = Duration::from_secs_f64(spec.timeout_s.max(0.001));
        let output = match tokio::time::timeout(timeout, handler.call(effective_args.clone(), ctx))
            .await
        {
            Ok(out) => out,
            Err(_) => {
                return (
                    error_block(
                        &item.id,
                        &item.name,
                        format!("Tool timed out after {}s", spec.timeout_s),
                    ),
                    effective_args,
                    None,
                    Value::Object(Map::new()),
                );
            }
        };

        let content = truncate_text(&output.text, spec.max_result_chars);
        let detail = bound_detail(output.detail);
        let block = Block::ToolResult {
            tool_use_id: item.id.clone(),
            name: item.name.clone(),
            content,
            is_error: output.is_error,
        };
        (block, effective_args, None, detail)
    }
}

#[async_trait]
impl ToolExecutorPort for ToolExecutor {
    fn schemas(&self, allowed: Option<&[String]>) -> Vec<ToolSchema> {
        self.tools.schemas(allowed)
    }

    fn spec_meta(&self, name: &str) -> Option<ToolSpecMeta> {
        self.tools.spec_meta(name)
    }

    async fn execute_batch(
        &self,
        calls: &[Block],
        ctx: &ToolContext,
        hook_ctx: &HookContext,
        allowed: Option<&[String]>,
    ) -> Vec<ToolExecutionResult> {
        self.execute_with_observer(calls, ctx, hook_ctx, allowed, None)
            .await
    }
}

fn error_block(tool_use_id: &str, name: &str, content: String) -> Block {
    Block::ToolResult {
        tool_use_id: tool_use_id.to_string(),
        name: name.to_string(),
        content,
        is_error: true,
    }
}

/// Bounds `detail` JSON to `MAX_DETAIL_CHARS`; replaces oversized payloads with `{truncated, chars}`.
pub fn bound_detail(detail: Value) -> Value {
    match &detail {
        Value::Null => return Value::Object(Map::new()),
        Value::Object(map) if map.is_empty() => return detail,
        _ => {}
    }
    let serialized = serde_json::to_string(&detail).unwrap_or_default();
    let chars = serialized.chars().count();
    if chars <= MAX_DETAIL_CHARS {
        detail
    } else {
        json!({ "truncated": true, "chars": chars })
    }
}

/// Truncates text keeping both head and tail (errors and totals usually sit at the end).
pub fn truncate_text(text: &str, limit: usize) -> String {
    let total = text.chars().count();
    if total <= limit {
        return text.to_string();
    }
    let head_len = limit.div_ceil(2);
    let tail_len = limit - head_len;
    let head: String = text.chars().take(head_len).collect();
    let tail: String = text
        .chars()
        .skip(total.saturating_sub(tail_len))
        .collect();
    let omitted = total - limit;
    format!("{head}\n…[{omitted} chars omitted]…\n{tail}")
}
