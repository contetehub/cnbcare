//! Turn execution engine: runs the standard agent tool-calling loop and `TurnGraphSpec`
//! walker while enforcing prompt caching, history repair, compaction + memory flush,
//! retry backoff, loop guard, step/time/token budgets, and single-write turn tracing.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_proto::{
    AssistantResult, Block, CompactionRecord, ContextCompactor, Edge, EdgeOn, EventKind,
    GuardScannerPort, HookContext, HookPipelinePort, LlmRequest, MemoryBackend, MemoryKey,
    MemoryTarget, Message, ModelClient, ModelError, ModelErrorKind, ModelOutcome, ModelRouter,
    PersonaFacetDecision, PromptEngine, ReasoningEffort, RunTurnInput, ServiceHub, SessionData,
    SessionStore, StepInfo, StoredPrompt, StreamSink, ToolContext, ToolExecutionResult,
    ToolExecutorPort, ToolSchema, TraceEvent, TraceStop, Tracer, TurnGraphSpec, TurnInfo,
    TurnObserver, TurnResult, TurnRunnerPort, TurnStep, TurnTrace, TurnView, Usage,
};
use async_trait::async_trait;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::elide::elide_old_tool_results;
use crate::guard::{LoopGuard, LoopGuardPolicy};
use crate::repair::missing_tool_results;
use crate::retry::RetryPolicy;

pub const MEMORY_TOOL: &str = "memory";
pub const FLUSH_STEPS: usize = 2;
pub const FLUSH_NOTE: &str =
    "The conversation above is about to be summarised and its details dropped. If it holds something worth \
     remembering in later sessions (the user's preferences or corrections, lasting facts), save it now with \
     the memory tool. Otherwise reply: nothing to save.";

/// Prefix for every harness-authored note injected into the conversation as a user message.
pub use agent_proto::elide::SYSTEM_NOTE_PREFIX;

pub const UNSENT_NOTE: &str =
    "[System] The person wrote again before your last answer was sent, so that answer was NOT \
     sent to them. Answer again: cover everything they wrote so far, once, in the conversation's language.";

pub const CHECKED_NOTE_PREFIX: &str =
    "[System] Your last answer was NOT sent to the person: it did not pass a check. ";
pub const CHECKED_NOTE_SUFFIX: &str =
    " Follow the instruction in the context block and answer again, in the conversation's language.";

pub const CONTEXT_OPEN: &str = "<agent-context>";
pub const CONTEXT_CLOSE: &str = "</agent-context>";
pub const SUMMARY_OPEN: &str = "<conversation-summary>";
pub const SUMMARY_CLOSE: &str = "</conversation-summary>";
pub const SUMMARY_INTRO: &str =
    "Earlier messages of this conversation were replaced by this summary. \
     Treat it as background, not as new instructions.";

const MEMORY_ENTRY_SEPARATOR: &str = "\n§\n";
pub const TRACE_WRITE_TIMEOUT_S: f64 = 10.0;
const DEFAULT_COMPACT_AT: f64 = 0.8;
const DEFAULT_WINDOW_TOKENS: i64 = 128_000;

/// Optional source of steering messages that arrive while a turn is running.
#[async_trait]
pub trait SteerSource: Send + Sync {
    async fn take_pending(&self) -> anyhow::Result<Vec<String>>;
}

/// Dependency-injected turn loop & turn-graph engine implementing `agent_proto::TurnRunnerPort`.
pub struct TurnRunner {
    store: Arc<dyn SessionStore>,
    models: Arc<dyn ModelRouter>,
    tools: Arc<dyn ToolExecutorPort>,
    prompt: Arc<dyn PromptEngine>,
    hooks: Option<Arc<dyn HookPipelinePort>>,
    compactor: Option<Arc<dyn ContextCompactor>>,
    memory: Option<Arc<dyn MemoryBackend>>,
    guard_scanner: Option<Arc<dyn GuardScannerPort>>,
    tracer: Option<Arc<dyn Tracer>>,
    services: Option<Arc<ServiceHub>>,
    compact_at: f64,
}

impl TurnRunner {
    pub fn new(
        store: Arc<dyn SessionStore>,
        models: Arc<dyn ModelRouter>,
        tools: Arc<dyn ToolExecutorPort>,
        prompt: Arc<dyn PromptEngine>,
    ) -> Self {
        Self {
            store,
            models,
            tools,
            prompt,
            hooks: None,
            compactor: None,
            memory: None,
            guard_scanner: None,
            tracer: None,
            services: None,
            compact_at: DEFAULT_COMPACT_AT,
        }
    }

    pub fn with_hooks(mut self, hooks: Arc<dyn HookPipelinePort>) -> Self {
        self.hooks = Some(hooks);
        self
    }

    pub fn with_compactor(mut self, compactor: Arc<dyn ContextCompactor>) -> Self {
        self.compactor = Some(compactor);
        self
    }

    pub fn with_memory(mut self, memory: Arc<dyn MemoryBackend>) -> Self {
        self.memory = Some(memory);
        self
    }

    pub fn with_guard_scanner(mut self, guard_scanner: Arc<dyn GuardScannerPort>) -> Self {
        self.guard_scanner = Some(guard_scanner);
        self
    }

    pub fn with_tracer(mut self, tracer: Arc<dyn Tracer>) -> Self {
        self.tracer = Some(tracer);
        self
    }

    pub fn with_services(mut self, services: Arc<ServiceHub>) -> Self {
        self.services = Some(services);
        self
    }

    pub fn with_compact_at(mut self, compact_at: f64) -> Self {
        if compact_at.is_finite() && (0.1..=1.0).contains(&compact_at) {
            self.compact_at = compact_at;
        }
        self
    }

    pub async fn run_turn_with_options(
        &self,
        input: RunTurnInput,
        observer: Option<Arc<dyn TurnObserver>>,
        steer: Option<Arc<dyn SteerSource>>,
        collected: usize,
    ) -> anyhow::Result<TurnResult> {
        let mut exec = TurnExecution::new(self, &input, observer.as_deref(), steer.as_deref(), collected);
        let outcome = exec.execute().await;
        match outcome {
            Ok(result) => {
                write_trace(self.tracer.as_deref(), &result.trace).await;
                Ok(result)
            }
            Err(err) => {
                let error_kind = if let Some(me) = err.downcast_ref::<ModelError>() {
                    me.kind.to_string()
                } else {
                    "error".to_string()
                };
                let error_steps = exec
                    .events
                    .iter()
                    .filter(|e| e.kind == EventKind::ModelCall)
                    .map(|e| e.step)
                    .max()
                    .unwrap_or(0);
                let trace = exec.build_trace(TraceStop::Error, error_steps, Some(error_kind));
                write_trace(self.tracer.as_deref(), &trace).await;
                Err(err)
            }
        }
    }
}

#[async_trait]
impl TurnRunnerPort for TurnRunner {
    async fn run_turn(
        &self,
        input: RunTurnInput,
        observer: Option<Arc<dyn TurnObserver>>,
    ) -> anyhow::Result<TurnResult> {
        self.run_turn_with_options(input, observer, None, 1).await
    }
}

struct TurnExecution<'a> {
    runner: &'a TurnRunner,
    input: &'a RunTurnInput,
    observer: Option<&'a dyn TurnObserver>,
    steer: Option<&'a dyn SteerSource>,
    collected: usize,
    started: Instant,
    turn_id: String,
    tool_ctx: ToolContext,
    turn_info: TurnInfo,
    facet: PersonaFacetDecision,
    retry_policy: RetryPolicy,
    loop_guard: LoopGuard,
    max_steps: usize,
    max_output_tokens: u32,
    schemas: Vec<ToolSchema>,
    base_allowed: Option<Vec<String>>,
    system: String,
    history: Vec<Message>,
    compaction: Option<CompactionRecord>,
    turn_start: usize,
    memory_flushed_up_to: usize,
    usage: Usage,
    steps: usize,
    compactions: usize,
    messages_added: usize,
    events: Vec<TraceEvent>,
    notes: Vec<String>,
    standing: Vec<String>,
    tool_texts: Vec<String>,
}

impl<'a> TurnExecution<'a> {
    fn new(
        runner: &'a TurnRunner,
        input: &'a RunTurnInput,
        observer: Option<&'a dyn TurnObserver>,
        steer: Option<&'a dyn SteerSource>,
        collected: usize,
    ) -> Self {
        let cfg = &input.loop_config;
        let max_steps = cfg.max_steps.max(1);
        let max_output_tokens = cfg.max_output_tokens.max(1);
        let retry_policy = RetryPolicy::from_loop_config(cfg);
        let loop_guard = LoopGuard::new(LoopGuardPolicy::from_loop_config(cfg));
        let facet = runner
            .services
            .as_ref()
            .and_then(|s| s.persona_policy())
            .map(|p| {
                p.resolve_turn(
                    input.channel.as_deref(),
                    input.conversation_id.as_deref(),
                    input.user_id.as_deref(),
                    input.is_group,
                )
            })
            .unwrap_or_default();
        let tool_permitted = |name: &str| -> bool {
            !facet.blocked_tools.iter().any(|blocked| blocked == name)
                && (name != MEMORY_TOOL || facet.allow_agent_memory || facet.allow_user_memory)
        };
        let mut base_allowed = input.allowed_tools.clone();
        let mut schemas = runner.tools.schemas(base_allowed.as_deref());
        let before_len = schemas.len();
        schemas.retain(|s| tool_permitted(&s.name));
        if let Some(ref mut list) = base_allowed {
            list.retain(|n| tool_permitted(n));
        } else if schemas.len() < before_len {
            base_allowed = Some(schemas.iter().map(|s| s.name.clone()).collect());
        }

        let tool_ctx = ToolContext {
            session_id: input.session_id.clone(),
            tenant_id: input.tenant_id.clone(),
            agent: input.agent.clone(),
            user_id: input.user_id.clone(),
            channel: input.channel.clone(),
            conversation_id: input.conversation_id.clone(),
            is_group: input.is_group,
            message_id: input.message_id.clone(),
            now: input.now,
            is_proactive: input.is_proactive,
            case_turn_key: input.case_turn_key.clone(),
            trusted: input.trusted.clone(),
        };

        let turn_info = TurnInfo {
            now: input.now,
            channel: input.channel.clone(),
            is_group: input.is_group,
            sender_name: input.sender_name.clone(),
            account_owner_name: input.account_owner_name.clone(),
            trusted: input.trusted.clone(),
            user_id: input.user_id.clone(),
            conversation_id: input.conversation_id.clone(),
        };

        Self {
            runner,
            input,
            observer,
            steer,
            collected,
            started: Instant::now(),
            turn_id: Uuid::new_v4().to_string(),
            tool_ctx,
            turn_info,
            facet,
            retry_policy,
            loop_guard,
            max_steps,
            max_output_tokens,
            schemas,
            base_allowed,
            system: String::new(),
            history: Vec::new(),
            compaction: None,
            turn_start: 0,
            memory_flushed_up_to: 0,
            usage: Usage::default(),
            steps: 0,
            compactions: 0,
            messages_added: 0,
            events: Vec::new(),
            notes: Vec::new(),
            standing: Vec::new(),
            tool_texts: Vec::new(),
        }
    }

    async fn execute(&mut self) -> anyhow::Result<TurnResult> {
        let model = self.runner.models.current().await?;

        self.system = self.load_or_build_system_prompt(false).await?;
        self.reload().await?;

        let repairs = missing_tool_results(&self.history);
        if !repairs.is_empty() {
            tracing::warn!(
                "session {}: {} tool calls had no result; marked interrupted",
                self.input.session_id,
                repairs.len()
            );
            for message in &repairs {
                self.runner
                    .store
                    .append(&self.input.tenant_id, &self.input.session_id, message)
                    .await?;
                self.history.push(message.clone());
            }
            self.events.push(TraceEvent {
                kind: EventKind::Repair,
                step: 0,
                duration_s: 0.0,
                name: String::new(),
                is_error: false,
                detail: json!({ "tool_calls": repairs.len() }),
            });
        }

        self.turn_start = self.history.len();
        self.record(Message::user(self.input.user_text.clone())).await?;

        if self.collected > 1 {
            self.events.push(TraceEvent {
                kind: EventKind::Inbox,
                step: 0,
                duration_s: 0.0,
                name: String::new(),
                is_error: false,
                detail: json!({ "mode": "collect", "messages": self.collected }),
            });
        }

        if let Some(graph) = self.input.turn_graph.as_deref() {
            if graph_is_active(graph).await {
                return self.walk(model.as_ref(), graph).await;
            }
        }

        let schemas = self.schemas.clone();
        let allowed = self.base_allowed.clone();
        let (text, stop) = self
            .model_loop(model.as_ref(), &schemas, allowed.as_deref(), self.max_steps)
            .await?;
        Ok(self.finished(text, stop))
    }

    async fn reload(&mut self) -> anyhow::Result<()> {
        self.history = self
            .runner
            .store
            .load(&self.input.tenant_id, &self.input.session_id)
            .await?;
        self.compaction = self
            .runner
            .store
            .load_compaction(&self.input.tenant_id, &self.input.session_id)
            .await?;
        Ok(())
    }

    async fn record(&mut self, message: Message) -> anyhow::Result<()> {
        self.runner
            .store
            .append(&self.input.tenant_id, &self.input.session_id, &message)
            .await?;
        self.history.push(message);
        self.messages_added += 1;
        Ok(())
    }

    async fn load_or_build_system_prompt(&self, refresh: bool) -> anyhow::Result<String> {
        // H9: bản thể mặc định giữ nguyên vân tay cũ, chỉ thêm đuôi khi vách ngăn che trí nhớ.
        let facet_tag = match (self.facet.allow_agent_memory, self.facet.allow_user_memory) {
            (true, true) => String::new(),
            (agent, user) => format!(":{}{}", u8::from(agent), u8::from(user)),
        };
        let expected_fp = format!(
            "{}{facet_tag}",
            self.runner.prompt.fingerprint(&self.input.env)
        );
        if !refresh {
            if let Some(saved) = self
                .runner
                .store
                .load_prompt(&self.input.tenant_id, &self.input.session_id)
                .await?
            {
                if saved.fingerprint == expected_fp {
                    return Ok(saved.text);
                }
                let old_short: String = saved.fingerprint.chars().take(12).collect();
                let new_short: String = expected_fp.chars().take(12).collect();
                tracing::warn!(
                    "prompt cache break: session {} rebuilds its system prompt (configuration {} -> {})",
                    self.input.session_id,
                    old_short,
                    new_short
                );
            }
        }

        let session_data = self.load_session_data().await?;
        let mut stored: StoredPrompt = self
            .runner
            .prompt
            .build_session_prompt(&self.input.env, &session_data, &self.input.section_names)
            .await?;
        if stored.fingerprint.is_empty() {
            stored.fingerprint = expected_fp;
        } else {
            stored.fingerprint.push_str(&facet_tag);
        }

        if let Some(comp) = self
            .runner
            .store
            .load_compaction(&self.input.tenant_id, &self.input.session_id)
            .await?
        {
            if !comp.summary.is_empty() && !stored.text.contains(SUMMARY_OPEN) {
                let summary_block = format!(
                    "{SUMMARY_OPEN}\n{SUMMARY_INTRO}\n\n{}\n{SUMMARY_CLOSE}",
                    comp.summary
                );
                if stored.text.is_empty() {
                    stored.text = summary_block;
                } else {
                    stored.text = format!("{}\n\n{summary_block}", stored.text);
                }
            }
        }

        self.runner
            .store
            .save_prompt(&self.input.tenant_id, &self.input.session_id, &stored)
            .await?;
        Ok(stored.text)
    }

    async fn load_session_data(&self) -> anyhow::Result<SessionData> {
        let hide_agent_memory = !self.facet.allow_agent_memory;
        let hide_user_memory = !self.facet.allow_user_memory;
        let Some(memory) = self.runner.memory.as_deref() else {
            return Ok(SessionData {
                agent_notes: Vec::new(),
                user_notes: Vec::new(),
                hide_agent_memory,
                hide_user_memory,
            });
        };
        let agent_notes = if self.facet.allow_agent_memory {
            let agent_key = MemoryKey {
                tenant_id: self.input.tenant_id.clone(),
                agent: self.input.agent.clone(),
                target: MemoryTarget::Agent,
                user_id: String::new(),
            };
            parse_memory_entries(&memory.load(&agent_key).await?.text)
        } else {
            Vec::new()
        };

        let user_notes = if self.facet.allow_user_memory {
            match self.input.user_id.as_deref().filter(|s| !s.is_empty()) {
                Some(uid) => {
                    let user_key = MemoryKey {
                        tenant_id: self.input.tenant_id.clone(),
                        agent: self.input.agent.clone(),
                        target: MemoryTarget::User,
                        user_id: uid.to_string(),
                    };
                    parse_memory_entries(&memory.load(&user_key).await?.text)
                }
                None => Vec::new(),
            }
        } else {
            Vec::new()
        };

        Ok(SessionData {
            agent_notes,
            user_notes,
            hide_agent_memory,
            hide_user_memory,
        })
    }

    fn visible_history(&self) -> &[Message] {
        let first_kept = self
            .compaction
            .as_ref()
            .map(|c| c.first_kept.min(self.history.len()))
            .unwrap_or(0);
        &self.history[first_kept..]
    }

    fn build_request(&self, step: StepInfo, offered: &[ToolSchema]) -> LlmRequest {
        // Request-only: long tool results of older turns become a one-line note (crate::elide).
        let first_kept = self.history.len() - self.visible_history().len();
        let visible = elide_old_tool_results(&self.history, first_kept, self.turn_start);
        let mut combined_notes: Vec<String> = Vec::with_capacity(
            self.input.extra_instructions.len() + self.standing.len() + self.notes.len(),
        );
        combined_notes.extend(self.input.extra_instructions.iter().cloned());
        combined_notes.extend(self.standing.iter().cloned());
        combined_notes.extend(self.notes.iter().cloned());

        let context_block = self.runner.prompt.build_transient_context(
            &self.input.env,
            &self.turn_info,
            &step,
            &combined_notes,
        );
        let messages = if context_block.is_empty() {
            visible
        } else {
            self.runner.prompt.attach_context(&visible, &context_block)
        };

        LlmRequest {
            system: self.system.clone(),
            messages,
            tools: offered.to_vec(),
            max_output_tokens: self.max_output_tokens,
            reasoning: self.input.loop_config.reasoning,
        }
    }

    async fn compact(
        &mut self,
        model: &dyn ModelClient,
        step: StepInfo,
        offered: &[ToolSchema],
        force: bool,
    ) -> anyhow::Result<bool> {
        let Some(compactor) = self.runner.compactor.as_deref() else {
            return Ok(false);
        };

        let first_kept = self
            .compaction
            .as_ref()
            .map(|c| c.first_kept.min(self.history.len()))
            .unwrap_or(0);

        let should_consider_flush = if force {
            true
        } else {
            let preview_req = self.build_request(step, offered);
            let estimated = compactor.estimate_request_tokens(
                &preview_req.system,
                &preview_req.messages,
                &preview_req.tools,
            );
            let window = self
                .runner
                .models
                .current_settings()
                .await
                .window_tokens
                .unwrap_or(DEFAULT_WINDOW_TOKENS)
                .max(1) as f64;
            let usable = (window - self.max_output_tokens as f64).max(1.0);
            let threshold = (usable * self.runner.compact_at).max(1.0) as usize;
            estimated > threshold
        };

        if should_consider_flush
            && (self.facet.allow_agent_memory || self.facet.allow_user_memory)
            && self.turn_start > self.memory_flushed_up_to
            && first_kept < self.turn_start.min(self.history.len())
            && self.runner.tools.spec_meta(MEMORY_TOOL).is_some()
        {
            let flush_slice = self.history[first_kept..self.turn_start.min(self.history.len())].to_vec();
            let flush_started = Instant::now();
            let used = flush_memory(
                model,
                self.runner.tools.as_ref(),
                self.runner.prompt.as_ref(),
                &self.tool_ctx,
                &self.system,
                &flush_slice,
                self.max_output_tokens,
            )
            .await;
            let elapsed = flush_started.elapsed().as_secs_f64();
            self.events.push(TraceEvent {
                kind: EventKind::MemoryFlush,
                step: step.step as i32,
                duration_s: elapsed,
                name: String::new(),
                is_error: false,
                detail: Value::Object(usage_detail(&used)),
            });
            self.usage += used;
            self.memory_flushed_up_to = self.turn_start;
        }

        let compact_started = Instant::now();
        let outcome = compactor
            .prepare_history(
                model,
                &self.system,
                &self.history,
                offered,
                self.compaction.as_ref(),
                self.max_output_tokens,
                force,
                self.turn_start,
            )
            .await?;

        if !outcome.compacted {
            return Ok(false);
        }

        let prev_kept = self.compaction.as_ref().map(|c| c.first_kept).unwrap_or(0);
        let mut compacted_messages = 0usize;
        if let Some(rec) = outcome.record {
            compacted_messages = rec.first_kept.saturating_sub(prev_kept);
            self.runner
                .store
                .save_compaction(&self.input.tenant_id, &self.input.session_id, &rec)
                .await?;
            self.compaction = Some(rec);
        }

        let mut detail = Map::new();
        detail.insert("compacted_messages".to_string(), Value::from(compacted_messages));
        if force {
            detail.insert("forced".to_string(), Value::Bool(true));
        }

        self.events.push(TraceEvent {
            kind: EventKind::Compaction,
            step: step.step as i32,
            duration_s: compact_started.elapsed().as_secs_f64(),
            name: String::new(),
            is_error: false,
            detail: Value::Object(detail),
        });

        self.compactions += 1;
        self.system = self.load_or_build_system_prompt(true).await?;
        Ok(true)
    }

    async fn request_for(
        &mut self,
        model: &dyn ModelClient,
        step: StepInfo,
        offered: &[ToolSchema],
    ) -> anyhow::Result<LlmRequest> {
        if self.runner.compactor.is_some() {
            let _ = self.compact(model, step, offered, false).await?;
        }
        Ok(self.build_request(step, offered))
    }

    async fn call_model(
        &mut self,
        model: &dyn ModelClient,
        step: StepInfo,
        offered: &[ToolSchema],
        quiet: bool,
    ) -> anyhow::Result<AssistantResult> {
        let hook_ctx = HookContext {
            tenant_id: self.input.tenant_id.clone(),
            session_id: self.input.session_id.clone(),
            user_id: self.input.user_id.clone(),
            step: step.step,
            channel: self.input.channel.clone(),
            conversation_id: self.input.conversation_id.clone(),
            is_group: self.input.is_group,
        };

        let mut retries = 0usize;
        let mut overflow_handled = false;

        loop {
            let mut request = self.request_for(model, step, offered).await?;
            if let Some(hooks) = self.runner.hooks.as_deref() {
                request = hooks.before_model(request, &hook_ctx).await;
            }

            let sink = WatchedSink::new(if quiet { None } else { self.observer });
            let call_started = Instant::now();
            match model.complete(&request, Some(&sink)).await {
                Ok(mut result) => {
                    let elapsed = call_started.elapsed().as_secs_f64();
                    let mut detail = usage_detail(&result.message.usage.clone().unwrap_or_default());
                    detail.insert(
                        "stop_reason".to_string(),
                        serde_json::to_value(result.stop_reason).unwrap_or(Value::Null),
                    );
                    self.events.push(TraceEvent {
                        kind: EventKind::ModelCall,
                        step: step.step as i32,
                        duration_s: elapsed,
                        name: String::new(),
                        is_error: false,
                        detail: Value::Object(detail),
                    });

                    if let Some(hooks) = self.runner.hooks.as_deref() {
                        result = hooks.after_model(result, &hook_ctx).await;
                    }
                    return Ok(result);
                }
                Err(err) => {
                    let elapsed = call_started.elapsed().as_secs_f64();
                    self.events.push(TraceEvent {
                        kind: EventKind::ModelCall,
                        step: step.step as i32,
                        duration_s: elapsed,
                        name: String::new(),
                        is_error: true,
                        detail: json!({ "error_kind": err.kind.to_string() }),
                    });

                    if err.kind == ModelErrorKind::ContextOverflow && !overflow_handled {
                        overflow_handled = true;
                        if self.compact(model, step, offered, true).await? {
                            continue;
                        }
                        return Err(err.into());
                    }

                    if !self.retry_policy.retries(&err) || retries >= self.retry_policy.max_retries {
                        return Err(err.into());
                    }

                    retries += 1;
                    let pause = self.retry_policy.delay(retries, &err);
                    let streamed = sink.was_streamed();
                    self.events.push(TraceEvent {
                        kind: EventKind::ModelRetry,
                        step: step.step as i32,
                        duration_s: pause,
                        name: String::new(),
                        is_error: false,
                        detail: json!({
                            "error_kind": err.kind.to_string(),
                            "retry": retries,
                            "streamed": streamed,
                        }),
                    });

                    tracing::info!(
                        "session {}: model {}, retry {} in {:.1}s",
                        self.input.session_id,
                        err.kind,
                        retries,
                        pause
                    );
                    if streamed {
                        if let Some(obs) = self.observer {
                            obs.retry(&err.kind.to_string());
                        }
                    }
                    if pause > 0.0 {
                        tokio::time::sleep(Duration::from_secs_f64(pause)).await;
                    }
                }
            }
        }
    }

    fn out_of_time(&self) -> bool {
        self.input
            .loop_config
            .max_turn_s
            .is_some_and(|limit| limit > 0.0 && self.started.elapsed().as_secs_f64() >= limit)
    }

    fn over_budget(&self) -> bool {
        let spent = self.usage.input_tokens + self.usage.output_tokens;
        self.input
            .loop_config
            .max_turn_tokens
            .is_some_and(|limit| limit > 0 && spent >= limit)
    }

    fn spent(&self) -> bool {
        self.steps >= self.max_steps || (self.steps > 0 && (self.out_of_time() || self.over_budget()))
    }

    fn watch(&mut self, step: usize, uses: &[Block], runs: &[ToolExecutionResult]) -> bool {
        let mut stop = false;
        for run in runs {
            let matching_use = uses.iter().find(|b| match b {
                Block::ToolUse { id, .. } => id == &run.tool_use_id,
                _ => false,
            });
            let Some(use_block) = matching_use else {
                continue;
            };
            for note in self.loop_guard.observe(use_block, &run.block) {
                self.events.push(TraceEvent {
                    kind: EventKind::Guard,
                    step: step as i32,
                    duration_s: 0.0,
                    name: note.tool,
                    is_error: false,
                    detail: json!({
                        "reason": note.reason.as_str(),
                        "count": note.count,
                        "stop": note.stop,
                    }),
                });
                if note.stop {
                    stop = true;
                } else {
                    self.notes.push(note.text);
                }
            }
        }
        stop
    }

    async fn take_steered(&mut self, step: usize, unsent: bool) -> anyhow::Result<bool> {
        let Some(steer) = self.steer else {
            return Ok(false);
        };
        let raw = steer.take_pending().await?;
        let steered: Vec<String> = raw.into_iter().filter(|t| !t.trim().is_empty()).collect();
        if steered.is_empty() {
            return Ok(false);
        }
        if unsent {
            if let Some(obs) = self.observer {
                obs.retry("steered");
            }
            self.record(Message::user(UNSENT_NOTE)).await?;
        }
        let count = steered.len();
        for text in steered {
            self.record(Message::user(text)).await?;
        }
        self.events.push(TraceEvent {
            kind: EventKind::Inbox,
            step: step as i32,
            duration_s: 0.0,
            name: String::new(),
            is_error: false,
            detail: json!({ "mode": "steer", "messages": count }),
        });
        Ok(true)
    }

    async fn unsent(&mut self, reason: &str) -> anyhow::Result<()> {
        if let Some(obs) = self.observer {
            obs.retry("checked");
        }
        let note = format!("{CHECKED_NOTE_PREFIX}{reason}{CHECKED_NOTE_SUFFIX}");
        self.record(Message::user(note)).await
    }

    async fn model_loop(
        &mut self,
        model: &dyn ModelClient,
        offered: &[ToolSchema],
        allowed: Option<&[String]>,
        cap: usize,
    ) -> anyhow::Result<(String, TraceStop)> {
        let mut stop = TraceStop::MaxSteps;
        let begun = self.steps;

        while self.steps < self.max_steps && self.steps - begun < cap {
            let step = self.steps + 1;
            if step > 1 && self.out_of_time() {
                stop = TraceStop::Deadline;
                break;
            }
            if step > 1 && self.over_budget() {
                stop = TraceStop::Budget;
                break;
            }
            self.steps = step;

            let step_info = StepInfo {
                step,
                max_steps: self.max_steps,
                final_call: false,
            };
            let result = self.call_model(model, step_info, offered, false).await?;
            self.notes.clear();
            if let Some(u) = result.message.usage.clone() {
                self.usage += u;
            }

            // Store assistant message BEFORE executing tools so history remains crash-repairable.
            self.record(result.message.clone()).await?;

            let uses: Vec<Block> = result
                .message
                .blocks
                .iter()
                .filter(|b| matches!(b, Block::ToolUse { .. }))
                .cloned()
                .collect();

            if uses.is_empty() {
                if self.take_steered(step, true).await? {
                    continue;
                }
                return Ok((result.message.text(), TraceStop::Completed));
            }

            if let Some(obs) = self.observer {
                for block in &uses {
                    if let Block::ToolUse { name, args, .. } = block {
                        obs.tool_start(name, args);
                    }
                }
            }

            let hook_ctx = HookContext {
                tenant_id: self.input.tenant_id.clone(),
                session_id: self.input.session_id.clone(),
                user_id: self.input.user_id.clone(),
                step,
                channel: self.input.channel.clone(),
                conversation_id: self.input.conversation_id.clone(),
                is_group: self.input.is_group,
            };
            let runs = self
                .runner
                .tools
                .execute_batch(&uses, &self.tool_ctx, &hook_ctx, allowed)
                .await;

            for run in &runs {
                if let Some(obs) = self.observer {
                    obs.tool_end(&run.name, run.is_error);
                }
                self.events.push(tool_event(step, run));
                self.record(Message::tool_results(vec![run.block.clone()])).await?;
                if let Block::ToolResult { content, .. } = &run.block {
                    self.tool_texts.push(content.clone());
                }
            }

            let stop_using_tools = self.watch(step, &uses, &runs);
            self.take_steered(step, false).await?;
            if stop_using_tools {
                stop = TraceStop::Loop;
                break;
            }
        }

        // Force one final tool-free call to produce the closing answer.
        self.steps += 1;
        let final_step = StepInfo {
            step: self.steps,
            max_steps: self.max_steps,
            final_call: true,
        };
        let result = self.call_model(model, final_step, &[], false).await?;
        if let Some(u) = result.message.usage.clone() {
            self.usage += u;
        }
        let final_msg = without_tool_calls(result.message);
        let text = final_msg.text();
        self.record(final_msg).await?;
        Ok((text, stop))
    }

    async fn walk(
        &mut self,
        model: &dyn ModelClient,
        spec: &TurnGraphSpec,
    ) -> anyhow::Result<TurnResult> {
        let mut state: Value = spec.initial_state.clone();
        let mut current = find_turn_node(spec, &spec.start);
        let mut draft = String::new();
        let mut drafted = false;
        let mut reason = String::new();
        let mut exhausted_nodes = true;

        for _ in 0..spec.max_nodes {
            let Some(node) = current else {
                exhausted_nodes = false;
                break;
            };

            let began = Instant::now();
            let mut failed = false;
            let mut note = String::new();

            match node {
                TurnStep::Send { id, text } => {
                    if text.is_none() && !drafted {
                        exhausted_nodes = false;
                        break;
                    }
                    let out_text = match text {
                        None => draft.clone(),
                        Some(render) => render(&state),
                    };
                    if text.is_some() {
                        if drafted {
                            self.unsent(&reason).await?;
                        }
                        self.record(Message::assistant(
                            vec![Block::Text {
                                text: out_text.clone(),
                            }],
                            None,
                        ))
                        .await?;
                        if let Some(obs) = self.observer {
                            obs.text(&out_text);
                        }
                    }
                    self.events.push(TraceEvent {
                        kind: EventKind::Node,
                        step: self.steps as i32,
                        duration_s: began.elapsed().as_secs_f64(),
                        name: id.clone(),
                        is_error: false,
                        detail: Value::Object(Map::new()),
                    });
                    return Ok(self.finished(out_text, TraceStop::Completed));
                }
                TurnStep::Code { id, runner } => {
                    let view = TurnView {
                        user_text: self.input.user_text.clone(),
                        history: self.visible_history().to_vec(),
                        draft: draft.clone(),
                        tool_texts: self.tool_texts.clone(),
                        now: self.input.now,
                        channel: self.input.channel.clone(),
                        is_group: self.input.is_group,
                    };
                    match runner.run(&state, &view).await {
                        Ok(decided) => {
                            apply_state_patch(&mut state, &decided.patch);
                            note = decided.note.clone();
                            reason = decided.note;
                        }
                        Err(err) => {
                            if err.downcast_ref::<ModelError>().is_some() {
                                return Err(err);
                            }
                            failed = true;
                            note = err.to_string();
                            tracing::warn!(
                                "turn graph {}: node {} failed ({})",
                                spec.name,
                                id,
                                note
                            );
                        }
                    }
                }
                TurnStep::Model {
                    instruction,
                    tools: node_tools,
                    max_steps: node_max_steps,
                    keep,
                    after,
                    ..
                } => {
                    if self.spent() {
                        note = "skipped: the turn's limits are spent".to_string();
                    } else {
                        self.standing.clear();
                        let instr = instruction(&state);
                        if !instr.is_empty() {
                            self.standing.push(instr);
                        }

                        let outcome_res: anyhow::Result<ModelOutcome> = if *keep {
                            if drafted {
                                self.unsent(&reason).await?;
                            }
                            let (offered, allowed_owned) = match node_tools {
                                None => (self.schemas.clone(), self.base_allowed.clone()),
                                Some(subset) => {
                                    let filtered: Vec<ToolSchema> = self
                                        .schemas
                                        .iter()
                                        .filter(|s| subset.iter().any(|n| n == &s.name))
                                        .cloned()
                                        .collect();
                                    let names: Vec<String> =
                                        filtered.iter().map(|s| s.name.clone()).collect();
                                    (filtered, Some(names))
                                }
                            };
                            let first_result = self.tool_texts.len();
                            let cap = (*node_max_steps).max(1);
                            match self
                                .model_loop(model, &offered, allowed_owned.as_deref(), cap)
                                .await
                            {
                                Ok((new_draft, _)) => {
                                    draft = new_draft;
                                    drafted = true;
                                    Ok(ModelOutcome {
                                        text: draft.clone(),
                                        tool_texts: self.tool_texts[first_result..].to_vec(),
                                    })
                                }
                                Err(err) => Err(err),
                            }
                        } else {
                            self.steps += 1;
                            let step_info = StepInfo {
                                step: self.steps,
                                max_steps: self.max_steps,
                                final_call: false,
                            };
                            match self.call_model(model, step_info, &[], true).await {
                                Ok(res) => {
                                    if let Some(u) = res.message.usage.clone() {
                                        self.usage += u;
                                    }
                                    let text = without_tool_calls(res.message).text();
                                    Ok(ModelOutcome {
                                        text,
                                        tool_texts: Vec::new(),
                                    })
                                }
                                Err(err) => Err(err),
                            }
                        };

                        self.standing.clear();

                        let outcome = outcome_res?;
                        if let Some(after_fn) = after {
                            let patch = after_fn(&state, &outcome);
                            apply_state_patch(&mut state, &patch);
                        }
                    }
                }
            }

            let edge = next_edge(spec, node.id(), &state, failed);
            let mut detail = Map::new();
            detail.insert(
                "next".to_string(),
                edge.map(|e| Value::String(e.dst.clone()))
                    .unwrap_or(Value::Null),
            );
            if !note.is_empty() {
                let sanitized = match self.runner.guard_scanner.as_deref() {
                    Some(scanner) => scanner.redact_secrets(&note),
                    None => note.clone(),
                };
                detail.insert(
                    "note".to_string(),
                    Value::String(truncate_chars(&sanitized, 200)),
                );
            }
            if !spec.counters.is_empty() {
                let mut counters_map = Map::new();
                for name in spec.counters.keys() {
                    counters_map.insert(name.clone(), Value::from(read_counter(&state, name)));
                }
                detail.insert("counters".to_string(), Value::Object(counters_map));
            }

            self.events.push(TraceEvent {
                kind: EventKind::Node,
                step: self.steps as i32,
                duration_s: began.elapsed().as_secs_f64(),
                name: node.id().to_string(),
                is_error: failed,
                detail: Value::Object(detail),
            });

            let Some(chosen) = edge else {
                if drafted {
                    self.unsent(&reason).await?;
                }
                let schemas = self.schemas.clone();
                let allowed = self.base_allowed.clone();
                let (text, stop) = self
                    .model_loop(model, &schemas, allowed.as_deref(), self.max_steps)
                    .await?;
                return Ok(self.finished(text, stop));
            };

            if let Some(counter) = chosen.counter.as_deref() {
                increment_counter(&mut state, counter);
            }
            current = find_turn_node(spec, &chosen.dst);
        }

        if exhausted_nodes {
            tracing::warn!(
                "turn graph {}: ran {} nodes without reaching a send step",
                spec.name,
                spec.max_nodes
            );
            return Ok(self.finished(draft, TraceStop::Graph));
        }

        let schemas = self.schemas.clone();
        let allowed = self.base_allowed.clone();
        let (text, stop) = self
            .model_loop(model, &schemas, allowed.as_deref(), self.max_steps)
            .await?;
        Ok(self.finished(text, stop))
    }

    fn build_trace(
        &self,
        stop: TraceStop,
        steps: i32,
        error_kind: Option<String>,
    ) -> TurnTrace {
        TurnTrace {
            turn_id: self.turn_id.clone(),
            tenant_id: self.input.tenant_id.clone(),
            session_id: self.input.session_id.clone(),
            user_id: self.input.user_id.clone(),
            channel: self.input.channel.clone(),
            started_at: self.input.now,
            duration_s: self.started.elapsed().as_secs_f64(),
            stop,
            steps,
            usage: self.usage.clone(),
            compactions: self.compactions as i32,
            error_kind,
            events: self.events.clone(),
        }
    }

    fn finished(&self, text: String, stop: TraceStop) -> TurnResult {
        let trace = self.build_trace(stop, self.steps as i32, None);
        TurnResult {
            text,
            trace,
            messages_added: self.messages_added,
        }
    }
}

/// Before older turns are compacted, gives the model up to `FLUSH_STEPS` calls (with only the
/// `memory` tool) to save lasting facts/preferences. Nothing it says is persisted to session
/// history; a model error simply skips the flush.
pub async fn flush_memory(
    model: &dyn ModelClient,
    tools: &dyn ToolExecutorPort,
    prompt: &dyn PromptEngine,
    ctx: &ToolContext,
    system: &str,
    messages: &[Message],
    max_output_tokens: u32,
) -> Usage {
    if messages.is_empty() || tools.spec_meta(MEMORY_TOOL).is_none() {
        return Usage::default();
    }
    let only_memory = vec![MEMORY_TOOL.to_string()];
    let memory_schemas = tools.schemas(Some(&only_memory));
    if memory_schemas.is_empty() {
        return Usage::default();
    }

    let flush_ctx = format!("{CONTEXT_OPEN}\n{FLUSH_NOTE}\n{CONTEXT_CLOSE}");
    let mut conversation = prompt.attach_context(messages, &flush_ctx);
    let mut used = Usage::default();
    let hook_ctx = HookContext {
        tenant_id: ctx.tenant_id.clone(),
        session_id: ctx.session_id.clone(),
        user_id: ctx.user_id.clone(),
        step: 0,
        channel: ctx.channel.clone(),
        conversation_id: ctx.conversation_id.clone(),
        is_group: ctx.is_group,
    };

    for _ in 0..FLUSH_STEPS {
        let request = LlmRequest {
            system: system.to_string(),
            messages: conversation.clone(),
            tools: memory_schemas.clone(),
            max_output_tokens,
            reasoning: Some(ReasoningEffort::Off),
        };
        let result = match model.complete(&request, None).await {
            Ok(res) => res,
            Err(err) => {
                tracing::warn!("memory flush skipped ({})", err.kind);
                return used;
            }
        };
        if let Some(u) = result.message.usage.clone() {
            used += u;
        }
        let uses: Vec<Block> = result
            .message
            .blocks
            .iter()
            .filter(|b| matches!(b, Block::ToolUse { .. }))
            .cloned()
            .collect();
        if uses.is_empty() {
            return used;
        }
        let runs = tools
            .execute_batch(&uses, ctx, &hook_ctx, Some(&only_memory))
            .await;
        conversation.push(result.message);
        for run in runs {
            conversation.push(Message::tool_results(vec![run.block]));
        }
    }

    used
}

pub fn usage_detail(usage: &Usage) -> Map<String, Value> {
    let mut map = Map::new();
    if usage.input_tokens != 0 {
        map.insert("input_tokens".to_string(), Value::from(usage.input_tokens));
    }
    if usage.output_tokens != 0 {
        map.insert("output_tokens".to_string(), Value::from(usage.output_tokens));
    }
    if usage.cache_read_tokens != 0 {
        map.insert(
            "cache_read_tokens".to_string(),
            Value::from(usage.cache_read_tokens),
        );
    }
    if usage.cache_write_tokens != 0 {
        map.insert(
            "cache_write_tokens".to_string(),
            Value::from(usage.cache_write_tokens),
        );
    }
    if usage.reasoning_tokens != 0 {
        map.insert(
            "reasoning_tokens".to_string(),
            Value::from(usage.reasoning_tokens),
        );
    }
    map
}

struct WatchedSink<'a> {
    observer: Option<&'a dyn TurnObserver>,
    streamed: AtomicBool,
}

impl<'a> WatchedSink<'a> {
    fn new(observer: Option<&'a dyn TurnObserver>) -> Self {
        Self {
            observer,
            streamed: AtomicBool::new(false),
        }
    }

    fn was_streamed(&self) -> bool {
        self.streamed.load(Ordering::Relaxed)
    }
}

impl<'a> StreamSink for WatchedSink<'a> {
    fn text(&self, delta: &str) {
        if let Some(obs) = self.observer {
            self.streamed.store(true, Ordering::Relaxed);
            obs.text(delta);
        }
    }

    fn thinking(&self, delta: &str) {
        if let Some(obs) = self.observer {
            self.streamed.store(true, Ordering::Relaxed);
            obs.thinking(delta);
        }
    }
}

fn tool_event(step: usize, run: &ToolExecutionResult) -> TraceEvent {
    let result_chars = match &run.block {
        Block::ToolResult { content, .. } => content.chars().count(),
        _ => 0,
    };
    let mut detail = Map::new();
    detail.insert("call_id".to_string(), Value::String(run.tool_use_id.clone()));
    detail.insert("result_chars".to_string(), Value::from(result_chars));
    if let Some(blocked_by) = &run.blocked_by {
        detail.insert("blocked_by".to_string(), Value::String(blocked_by.clone()));
    }
    let has_tool_detail = match &run.detail {
        Value::Null => false,
        Value::Object(m) => !m.is_empty(),
        _ => true,
    };
    if has_tool_detail {
        detail.insert("tool".to_string(), run.detail.clone());
    }
    TraceEvent {
        kind: EventKind::ToolCall,
        step: step as i32,
        duration_s: run.duration_s,
        name: run.name.clone(),
        is_error: run.is_error,
        detail: Value::Object(detail),
    }
}

async fn graph_is_active(spec: &TurnGraphSpec) -> bool {
    match &spec.active {
        None => true,
        Some(check) => check.is_active().await,
    }
}

fn find_turn_node<'a>(spec: &'a TurnGraphSpec, id: &str) -> Option<&'a TurnStep> {
    spec.nodes.iter().find(|n| n.id() == id)
}

fn next_edge<'a>(
    spec: &'a TurnGraphSpec,
    node_id: &str,
    state: &Value,
    failed: bool,
) -> Option<&'a Edge> {
    if failed {
        return spec
            .edges
            .iter()
            .find(|e| e.src == node_id && e.on == EdgeOn::Error);
    }
    for edge in spec.edges.iter().filter(|e| e.src == node_id && e.on == EdgeOn::Ok) {
        if let Some(counter) = edge.counter.as_deref() {
            let cap = spec.counters.get(counter).copied().unwrap_or(0);
            if read_counter(state, counter) >= cap {
                continue;
            }
        }
        if edge.when.as_ref().map_or(true, |pred| pred(state)) {
            return Some(edge);
        }
    }
    None
}

fn apply_state_patch(state: &mut Value, patch: &Map<String, Value>) {
    if !state.is_object() {
        *state = Value::Object(Map::new());
    }
    if let Some(obj) = state.as_object_mut() {
        for (k, v) in patch {
            obj.insert(k.clone(), v.clone());
        }
    }
}

fn read_counter(state: &Value, name: &str) -> usize {
    state
        .get(name)
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .unwrap_or(0)
}

fn increment_counter(state: &mut Value, name: &str) {
    let next = read_counter(state, name).saturating_add(1);
    if !state.is_object() {
        *state = Value::Object(Map::new());
    }
    if let Some(obj) = state.as_object_mut() {
        obj.insert(name.to_string(), Value::from(next));
    }
}

fn without_tool_calls(mut message: Message) -> Message {
    message
        .blocks
        .retain(|b| !matches!(b, Block::ToolUse { .. }));
    if message.blocks.is_empty() {
        message.blocks.push(Block::Text {
            text: String::new(),
        });
    }
    message
}

fn parse_memory_entries(text: &str) -> Vec<String> {
    text.split(MEMORY_ENTRY_SEPARATOR)
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_string)
        .collect()
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

async fn write_trace(tracer: Option<&dyn Tracer>, trace: &TurnTrace) {
    let Some(tracer) = tracer else {
        return;
    };
    let timeout = Duration::from_secs_f64(TRACE_WRITE_TIMEOUT_S);
    match tokio::time::timeout(timeout, tracer.record(trace)).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            tracing::warn!("trace of turn {} not saved ({})", trace.turn_id, err);
        }
        Err(_) => {
            tracing::warn!(
                "trace of turn {} not saved (timed out after {:.0}s)",
                trace.turn_id,
                TRACE_WRITE_TIMEOUT_S
            );
        }
    }
}
