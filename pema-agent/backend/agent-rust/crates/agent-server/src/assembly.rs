//! Dynamic agent assembly adapters: breaks the `PluginHost <-> ChannelHub` startup cycle
//! via [`LateChannelHost`] and caches live tool registries, prompt builders, hook pipelines,
//! and context compactors keyed by `(plugin_host.version(), shared_settings.generation())`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use agent_proto::{
    AssistantResult, Block, ChannelAdapter, ChannelHost, CompactedHistory, CompactionRecord,
    ContextCompactor, HookContext, HookPipelinePort, LlmRequest, MemoryBackend, Message,
    ModelClient, ObservedMessage, OutboundMessage, PromptEngine, PromptEnv, SessionData, StepInfo,
    StoredPrompt, ToolAudience, ToolContext, ToolExecutionResult, ToolExecutorPort, ToolHandler,
    ToolSchema, ToolSpecMeta, TurnInfo,
};
use async_trait::async_trait;
use core_context::{
    builtin_sections_with_limits, ContextManager, ContextPolicy, MemoryService, PromptBuilder,
    TokenEstimator, WindowProvider, make_memory_tool,
};
use core_llm_tools::{
    injection_guard, make_get_datetime_tool, make_web_fetch_tool, make_web_search_tool,
    result_warning, secret_redactor, secret_redactor_from_env, HookPipeline, ToolExecutor,
    ToolRegistry,
};
use runtime_cases_plugins::{CaseEngine, PluginHost};
use runtime_dispatch::ChannelHub;
use runtime_store::{AgentSettingsStore, DynamicModelRouter, EffectiveAgent};
use serde_json::{Map, Value};
use tracing::warn;

// ============================================================================
// LateChannelHost (breaks PluginHost <-> ChannelHub initialization cycle)
// ============================================================================

/// Forwarding `agent_proto::ChannelHost` that buffers nothing and delegates to a
/// [`ChannelHub`] attached before `plugin_manager.start().await` runs.
#[derive(Default)]
pub struct LateChannelHost {
    inner: RwLock<Option<Arc<ChannelHub>>>,
}

impl LateChannelHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn attach(&self, hub: Arc<ChannelHub>) {
        if let Ok(mut guard) = self.inner.write() {
            *guard = Some(hub);
        }
    }

    fn hub(&self) -> Option<Arc<ChannelHub>> {
        self.inner.read().ok().and_then(|g| g.clone())
    }
}

#[async_trait]
impl ChannelHost for LateChannelHost {
    async fn register_channel(
        &self,
        plugin: &str,
        adapter: Arc<dyn ChannelAdapter>,
    ) -> anyhow::Result<()> {
        if let Some(hub) = self.hub() {
            hub.register_channel(plugin, adapter).await?;
        }
        Ok(())
    }

    async fn unregister_channel(&self, plugin: &str, channel_name: &str) -> anyhow::Result<()> {
        if let Some(hub) = self.hub() {
            hub.unregister_channel(plugin, channel_name).await?;
        }
        Ok(())
    }

    fn channel_plugin(&self, channel: &str) -> Option<String> {
        self.hub().and_then(|hub| hub.channel_plugin(channel))
    }

    async fn observe(&self, message: ObservedMessage) {
        if let Some(hub) = self.hub() {
            hub.observe(message).await;
        }
    }

    async fn send_outbound(&self, channel: &str, message: OutboundMessage) -> anyhow::Result<()> {
        let Some(hub) = self.hub() else {
            anyhow::bail!("channel hub is not attached yet");
        };
        hub.send_outbound(channel, message).await
    }
}

// ============================================================================
// SharedSettings (sync snapshot cache + generation over AgentSettingsStore)
// ============================================================================

/// Wraps [`AgentSettingsStore`] with a synchronous `RwLock<EffectiveAgent>` mirror and
/// a monotonically increasing `generation` counter so synchronous trait methods and
/// `LiveAgent` / `CaseEngine` closures always observe the latest settings without blocking.
pub struct SharedSettings {
    store: Arc<AgentSettingsStore>,
    effective: RwLock<EffectiveAgent>,
    generation: AtomicU64,
}

impl SharedSettings {
    pub async fn new(store: Arc<AgentSettingsStore>) -> Self {
        let initial = store.effective().await;
        Self {
            store,
            effective: RwLock::new(initial),
            generation: AtomicU64::new(0),
        }
    }

    pub fn version(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn current_sync(&self) -> EffectiveAgent {
        self.effective
            .read()
            .expect("shared settings lock poisoned")
            .clone()
    }

    async fn sync_snapshot(&self, bump: bool) {
        let latest = self.store.effective().await;
        let changed = {
            let mut guard = self
                .effective
                .write()
                .expect("shared settings lock poisoned");
            let diff = bump || guard.version != latest.version;
            *guard = latest;
            diff
        };
        if changed {
            self.generation.fetch_add(1, Ordering::AcqRel);
        }
    }

    pub async fn start(&self) -> anyhow::Result<()> {
        let _ = self.store.refresh(true).await?;
        self.sync_snapshot(true).await;
        Ok(())
    }

    pub async fn refresh(&self, force: bool) -> anyhow::Result<bool> {
        let changed = self.store.refresh(force).await?;
        if changed || force {
            self.sync_snapshot(changed).await;
        }
        Ok(changed)
    }

    pub async fn show(&self) -> anyhow::Result<Value> {
        self.store.show().await
    }

    pub async fn patch(
        &self,
        changes: &Map<String, Value>,
        by: Option<&str>,
    ) -> anyhow::Result<Value> {
        let out = self.store.patch(changes, by).await?;
        self.sync_snapshot(true).await;
        Ok(out)
    }

    pub async fn reset(&self, by: Option<&str>) -> anyhow::Result<Value> {
        let out = self.store.reset(by).await?;
        self.sync_snapshot(true).await;
        Ok(out)
    }

    pub async fn tools(&self, plugin_tools: &[ToolSpecMeta]) -> anyhow::Result<Value> {
        self.store.tools(plugin_tools).await
    }

    pub async fn set_tool(
        &self,
        name: &str,
        enabled: Option<bool>,
        plugin_tools: &[ToolSpecMeta],
        by: Option<&str>,
    ) -> anyhow::Result<Value> {
        let out = self.store.set_tool(name, enabled, plugin_tools, by).await?;
        self.sync_snapshot(true).await;
        Ok(out)
    }
}

// ============================================================================
// Core built-in tool descriptors & helpers
// ============================================================================

/// Returns `(name, description)` metadata for the built-in core tools so
/// `AgentSettingsStore` can expose them on `/v1/admin/tools` and validate toggles.
pub fn core_tool_descriptors(timezone: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let tz = if timezone.is_empty() { "UTC" } else { timezone };
    if let Ok(dt) = make_get_datetime_tool(tz, None) {
        let s = dt.spec();
        out.push((s.name.clone(), s.description.clone()));
    } else if let Ok(dt) = make_get_datetime_tool("UTC", None) {
        let s = dt.spec();
        out.push((s.name.clone(), s.description.clone()));
    }
    let wf = make_web_fetch_tool(None, None);
    out.push((wf.spec().name.clone(), wf.spec().description.clone()));
    let ws = make_web_search_tool(None, None);
    out.push((ws.spec().name.clone(), ws.spec().description.clone()));
    out
}

fn build_builtin_tool_hooks(
    effective: &EffectiveAgent,
    env: &BTreeMap<String, String>,
    plugins: &PluginHost,
) -> HookPipeline {
    let mut pipeline = HookPipeline::new();
    let guards = &effective.profile.guards;
    if guards.injection_scan {
        pipeline.add_pre_tool(injection_guard());
    }
    if guards.redact_secrets {
        if env.is_empty() {
            pipeline.add_post_tool(secret_redactor_from_env());
        } else {
            pipeline.add_post_tool(secret_redactor(
                env.iter().map(|(k, v)| (k.as_str(), v.as_str())),
            ));
        }
    }
    if guards.warn_tool_results {
        pipeline.add_post_tool(result_warning());
    }

    let contributions = plugins.contributions();
    for hook in contributions.pre_tool_hooks {
        pipeline.add_pre_tool(hook);
    }
    for hook in contributions.post_tool_hooks {
        pipeline.add_post_tool(hook);
    }
    pipeline
}

// ============================================================================
// DynamicToolExecutor (implements agent_proto::ToolExecutorPort)
// ============================================================================

struct CachedTools {
    key: (u64, u64),
    registry: Arc<ToolRegistry>,
    executor: Arc<ToolExecutor>,
}

/// Dynamically builds and caches `ToolRegistry` + `ToolExecutor` from the effective
/// profile, memory backend, case engine tools, plugin tools, and pre/post tool hooks.
pub struct DynamicToolExecutor {
    plugin_host: Arc<PluginHost>,
    settings: Arc<SharedSettings>,
    memory_backend: Arc<dyn MemoryBackend>,
    cases: Arc<CaseEngine>,
    env: BTreeMap<String, String>,
    cache: RwLock<Option<CachedTools>>,
}

impl DynamicToolExecutor {
    pub fn new(
        plugin_host: Arc<PluginHost>,
        settings: Arc<SharedSettings>,
        memory_backend: Arc<dyn MemoryBackend>,
        cases: Arc<CaseEngine>,
        env: BTreeMap<String, String>,
    ) -> Self {
        Self {
            plugin_host,
            settings,
            memory_backend,
            cases,
            env,
            cache: RwLock::new(None),
        }
    }

    fn current_key(&self) -> (u64, u64) {
        (self.plugin_host.version(), self.settings.version())
    }

    fn get_or_build(&self) -> (Arc<ToolRegistry>, Arc<ToolExecutor>) {
        let key = self.current_key();
        if let Ok(guard) = self.cache.read() {
            if let Some(ref cached) = *guard {
                if cached.key == key {
                    return (Arc::clone(&cached.registry), Arc::clone(&cached.executor));
                }
            }
        }

        let effective = self.settings.current_sync();
        let contributions = self.plugin_host.contributions();
        let mut registry = ToolRegistry::new();

        // 1. Built-in core tools enabled in effective profile.
        let tz = effective.profile.agent.timezone.as_str();
        for name in &effective.profile.agent.tools {
            let handler: Option<Arc<dyn ToolHandler>> = match name.as_str() {
                "get_datetime" => make_get_datetime_tool(tz, None)
                    .or_else(|_| make_get_datetime_tool("UTC", None))
                    .ok(),
                "web_fetch" => Some(make_web_fetch_tool(None, None)),
                "web_search" => Some(make_web_search_tool(None, None)),
                _ => None,
            };
            if let Some(h) = handler {
                if let Err(err) = registry.register(h) {
                    warn!(tool = %name, error = %err, "failed registering built-in tool");
                }
            }
        }

        // 2. Memory tool when enabled.
        if effective.profile.memory.enabled {
            match MemoryService::new(
                Arc::clone(&self.memory_backend),
                effective.profile.memory_limits(),
            ) {
                Ok(svc) => {
                    let mem_tool =
                        make_memory_tool(Arc::new(svc), effective.profile.agent.name.clone());
                    if let Err(err) = registry.register(mem_tool) {
                        warn!(error = %err, "failed registering memory tool");
                    }
                }
                Err(err) => {
                    warn!(error = %err, "failed initializing memory service for tool");
                }
            }
        }

        // 3. Case steering tools when any plugin declares cases.
        if !contributions.cases.is_empty() {
            for tool in self.cases.tools() {
                let tname = tool.spec().name.clone();
                if let Err(err) = registry.register(tool) {
                    warn!(tool = %tname, error = %err, "failed registering case tool");
                }
            }
        }

        // 4. Plugin tools, excluding admin-disabled tools.
        for tool in contributions.tools {
            let tname = tool.spec().name.clone();
            if effective.disabled_tools.contains(&tname) {
                continue;
            }
            if let Err(err) = registry.register(tool) {
                warn!(tool = %tname, error = %err, "failed registering plugin tool");
            }
        }

        let hooks = Arc::new(build_builtin_tool_hooks(
            &effective,
            &self.env,
            &self.plugin_host,
        ));
        let registry = Arc::new(registry);
        let max_parallel = effective.profile.guards.max_parallel_tools.max(1);
        let max_per_step = effective.profile.guards.max_tool_calls_per_step.max(1);
        let executor = Arc::new(
            ToolExecutor::new(
                Arc::clone(&registry),
                hooks,
                max_parallel,
                max_per_step,
            )
            .unwrap_or_else(|_| ToolExecutor::with_defaults(Arc::clone(&registry), Arc::new(HookPipeline::new()))),
        );

        if let Ok(mut guard) = self.cache.write() {
            *guard = Some(CachedTools {
                key,
                registry: Arc::clone(&registry),
                executor: Arc::clone(&executor),
            });
        }

        (registry, executor)
    }

    pub fn tool_names(&self) -> Vec<String> {
        let (registry, _) = self.get_or_build();
        registry.names()
    }

    /// Mọi tên công cụ registry có thể có (cùng bốn bước như `get_or_build`), trước khi trừ
    /// công cụ quản trị viên tắt: tắt một công cụ không làm bảng nhân sự sai.
    pub fn known_tool_names(&self) -> BTreeSet<String> {
        let effective = self.settings.current_sync();
        let contributions = self.plugin_host.contributions();
        let mut names = BTreeSet::new();
        // 1. Core tools: same match arms as get_or_build.
        for name in &effective.profile.agent.tools {
            if matches!(name.as_str(), "get_datetime" | "web_fetch" | "web_search") {
                names.insert(name.clone());
            }
        }
        // 2. Memory tool.
        if effective.profile.memory.enabled {
            names.insert(core_context::MEMORY_TOOL_NAME.to_string());
        }
        // 3. Case steering tools.
        if !contributions.cases.is_empty() {
            names.extend(self.cases.tools().iter().map(|t| t.spec().name.clone()));
        }
        // 4. Plugin tools, disabled ones included.
        names.extend(contributions.tools.iter().map(|t| t.spec().name.clone()));
        names
    }

    /// Mọi handler ứng với đúng tập `known_tool_names`, theo tên: công cụ lõi và bộ nhớ lấy từ
    /// registry đang dựng, công cụ ca và công cụ plugin (kể cả công cụ đang tắt) lấy thẳng từ nguồn.
    fn known_tool_handlers(&self) -> Vec<(String, Vec<Arc<dyn ToolHandler>>)> {
        let contributions = self.plugin_host.contributions();
        let mut sources: Vec<Arc<dyn ToolHandler>> = Vec::new();
        if !contributions.cases.is_empty() {
            sources.extend(self.cases.tools());
        }
        sources.extend(contributions.tools.iter().cloned());
        let (registry, _) = self.get_or_build();
        self.known_tool_names()
            .into_iter()
            .map(|name| {
                let mut found: Vec<Arc<dyn ToolHandler>> = registry.get(&name).into_iter().collect();
                for h in sources.iter().filter(|h| h.spec().name == name) {
                    if !found.iter().any(|f| Arc::ptr_eq(f, h)) {
                        found.push(Arc::clone(h));
                    }
                }
                (name, found)
            })
            .collect()
    }

    /// Đối tượng dùng của từng công cụ trong `known_tool_names` (luật 7 của bảng nhân sự).
    /// Trùng tên ở nhiều nguồn thì lấy `Internal` (hẹp nhất).
    pub fn known_tool_audience(&self) -> BTreeMap<String, ToolAudience> {
        self.known_tool_handlers()
            .into_iter()
            .map(|(name, handlers)| {
                let audience = handlers
                    .iter()
                    .map(|h| h.audience())
                    .max()
                    .unwrap_or_default();
                (name, audience)
            })
            .collect()
    }

    /// Spec của từng công cụ trong `known_tool_names` (một spec mỗi tên), để kiểm trần mô tả (H9).
    pub fn known_tool_specs(&self) -> Vec<ToolSpecMeta> {
        self.known_tool_handlers()
            .into_iter()
            .filter_map(|(_, handlers)| handlers.first().map(|h| h.spec().clone()))
            .collect()
    }
}

#[async_trait]
impl ToolExecutorPort for DynamicToolExecutor {
    fn schemas(&self, allowed: Option<&[String]>) -> Vec<ToolSchema> {
        let (registry, _) = self.get_or_build();
        registry.schemas(allowed)
    }

    fn spec_meta(&self, name: &str) -> Option<ToolSpecMeta> {
        let (registry, _) = self.get_or_build();
        registry.spec_meta(name)
    }

    async fn execute_batch(
        &self,
        calls: &[Block],
        ctx: &ToolContext,
        hook_ctx: &HookContext,
        allowed: Option<&[String]>,
    ) -> Vec<ToolExecutionResult> {
        let (_, executor) = self.get_or_build();
        executor.execute_batch(calls, ctx, hook_ctx, allowed).await
    }
}

// ============================================================================
// DynamicPromptEngine (implements agent_proto::PromptEngine)
// ============================================================================

struct CachedPrompt {
    key: (u64, u64),
    builder: Arc<PromptBuilder>,
    section_names: Vec<String>,
}

/// Dynamically builds and caches `core_context::PromptBuilder` with built-in sections
/// (sized to the effective memory limits) plus plugin session/turn/step sections.
pub struct DynamicPromptEngine {
    plugin_host: Arc<PluginHost>,
    settings: Arc<SharedSettings>,
    memory_backend: Arc<dyn MemoryBackend>,
    cache: RwLock<Option<CachedPrompt>>,
}

impl DynamicPromptEngine {
    pub fn new(
        plugin_host: Arc<PluginHost>,
        settings: Arc<SharedSettings>,
        memory_backend: Arc<dyn MemoryBackend>,
    ) -> Self {
        Self {
            plugin_host,
            settings,
            memory_backend,
            cache: RwLock::new(None),
        }
    }

    fn current_key(&self) -> (u64, u64) {
        (self.plugin_host.version(), self.settings.version())
    }

    fn get_or_build(&self) -> (Arc<PromptBuilder>, Vec<String>) {
        let key = self.current_key();
        if let Ok(guard) = self.cache.read() {
            if let Some(ref cached) = *guard {
                if cached.key == key {
                    return (Arc::clone(&cached.builder), cached.section_names.clone());
                }
            }
        }

        let effective = self.settings.current_sync();
        let contributions = self.plugin_host.contributions();

        let mut registry = builtin_sections_with_limits(effective.profile.memory_limits());
        let mut extra_names = Vec::new();

        for sec in contributions.session_sections {
            let name = sec.name().to_string();
            match registry.register_session(sec) {
                Ok(()) => extra_names.push(name),
                Err(err) => warn!(section = %name, error = %err, "failed registering plugin session section"),
            }
        }
        for sec in contributions.turn_sections {
            let name = sec.name().to_string();
            match registry.register_turn(sec) {
                Ok(()) => extra_names.push(name),
                Err(err) => warn!(section = %name, error = %err, "failed registering plugin turn section"),
            }
        }
        for sec in contributions.step_sections {
            let name = sec.name().to_string();
            match registry.register_step(sec) {
                Ok(()) => extra_names.push(name),
                Err(err) => warn!(section = %name, error = %err, "failed registering plugin step section"),
            }
        }

        let mut names: Vec<String> = Vec::new();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for name in &effective.profile.prompt.sections {
            if registry.get(name).is_some() && seen.insert(name.clone()) {
                names.push(name.clone());
            }
        }
        for name in extra_names {
            if registry.get(&name).is_some() && seen.insert(name.clone()) {
                names.push(name);
            }
        }

        let mut builder = PromptBuilder::from_registry(registry, names.clone())
            .unwrap_or_else(|_| PromptBuilder::new());
        if effective.profile.memory.enabled {
            match MemoryService::new(
                Arc::clone(&self.memory_backend),
                effective.profile.memory_limits(),
            ) {
                Ok(svc) => {
                    builder = builder.with_memory(Arc::new(svc));
                }
                Err(err) => {
                    warn!(error = %err, "failed initializing memory service for prompt");
                }
            }
        }

        let builder = Arc::new(builder);
        if let Ok(mut guard) = self.cache.write() {
            *guard = Some(CachedPrompt {
                key,
                builder: Arc::clone(&builder),
                section_names: names.clone(),
            });
        }
        (builder, names)
    }

    pub fn effective_section_names(&self) -> Vec<String> {
        self.get_or_build().1
    }
}

#[async_trait]
impl PromptEngine for DynamicPromptEngine {
    fn fingerprint(&self, env: &PromptEnv) -> String {
        let (builder, _) = self.get_or_build();
        builder.fingerprint(env)
    }

    async fn build_session_prompt(
        &self,
        env: &PromptEnv,
        data: &SessionData,
        section_names: &[String],
    ) -> anyhow::Result<StoredPrompt> {
        let (builder, _) = self.get_or_build();
        builder.build_session_prompt(env, data, section_names).await
    }

    fn build_transient_context(
        &self,
        env: &PromptEnv,
        turn: &TurnInfo,
        step: &StepInfo,
        extra_notes: &[String],
    ) -> String {
        let (builder, _) = self.get_or_build();
        builder.build_transient_context(env, turn, step, extra_notes)
    }

    fn attach_context(&self, messages: &[Message], context_block: &str) -> Vec<Message> {
        let (builder, _) = self.get_or_build();
        builder.attach_context(messages, context_block)
    }
}

// ============================================================================
// DynamicHookPipeline (implements agent_proto::HookPipelinePort)
// ============================================================================

struct CachedHooks {
    key: (u64, u64),
    pipeline: Arc<HookPipeline>,
}

/// Dynamically builds and caches model-level hooks (`pre_model_hooks` + `post_model_hooks`)
/// from the enabled plugins alongside the built-in pipeline.
pub struct DynamicHookPipeline {
    plugin_host: Arc<PluginHost>,
    settings: Arc<SharedSettings>,
    env: BTreeMap<String, String>,
    cache: RwLock<Option<CachedHooks>>,
}

impl DynamicHookPipeline {
    pub fn new(
        plugin_host: Arc<PluginHost>,
        settings: Arc<SharedSettings>,
        env: BTreeMap<String, String>,
    ) -> Self {
        Self {
            plugin_host,
            settings,
            env,
            cache: RwLock::new(None),
        }
    }

    fn current_key(&self) -> (u64, u64) {
        (self.plugin_host.version(), self.settings.version())
    }

    fn get_or_build(&self) -> Arc<HookPipeline> {
        let key = self.current_key();
        if let Ok(guard) = self.cache.read() {
            if let Some(ref cached) = *guard {
                if cached.key == key {
                    return Arc::clone(&cached.pipeline);
                }
            }
        }

        let effective = self.settings.current_sync();
        let mut pipeline = build_builtin_tool_hooks(&effective, &self.env, &self.plugin_host);
        let contributions = self.plugin_host.contributions();
        for hook in contributions.pre_model_hooks {
            pipeline.add_pre_model(hook);
        }
        for hook in contributions.post_model_hooks {
            pipeline.add_post_model(hook);
        }

        let pipeline = Arc::new(pipeline);
        if let Ok(mut guard) = self.cache.write() {
            *guard = Some(CachedHooks {
                key,
                pipeline: Arc::clone(&pipeline),
            });
        }
        pipeline
    }
}

#[async_trait]
impl HookPipelinePort for DynamicHookPipeline {
    async fn before_model(&self, req: LlmRequest, ctx: &HookContext) -> LlmRequest {
        let pipeline = self.get_or_build();
        pipeline.before_model(req, ctx).await
    }

    async fn after_model(&self, res: AssistantResult, ctx: &HookContext) -> AssistantResult {
        let pipeline = self.get_or_build();
        pipeline.after_model(res, ctx).await
    }
}

// ============================================================================
// DynamicCompactor (implements agent_proto::ContextCompactor)
// ============================================================================

struct CachedCompactor {
    key: (u64, u64),
    manager: Option<Arc<ContextManager>>,
    estimator: TokenEstimator,
}

/// Delegates to `core_context::ContextManager` using the current effective `[context]`
/// policy and live `window_tokens` from `DynamicModelRouter` (when configured).
pub struct DynamicCompactor {
    plugin_host: Arc<PluginHost>,
    settings: Arc<SharedSettings>,
    dynamic_model: Option<Arc<DynamicModelRouter>>,
    cache: RwLock<Option<CachedCompactor>>,
}

impl DynamicCompactor {
    pub fn new(
        plugin_host: Arc<PluginHost>,
        settings: Arc<SharedSettings>,
        dynamic_model: Option<Arc<DynamicModelRouter>>,
    ) -> Self {
        Self {
            plugin_host,
            settings,
            dynamic_model,
            cache: RwLock::new(None),
        }
    }

    fn current_key(&self) -> (u64, u64) {
        (self.plugin_host.version(), self.settings.version())
    }

    fn get_or_build(&self) -> (Option<Arc<ContextManager>>, TokenEstimator) {
        let key = self.current_key();
        if let Ok(guard) = self.cache.read() {
            if let Some(ref cached) = *guard {
                if cached.key == key {
                    return (cached.manager.clone(), cached.estimator);
                }
            }
        }

        let effective = self.settings.current_sync();
        let ctx_sec = &effective.profile.context;
        let estimator = TokenEstimator::new(ctx_sec.chars_per_token).unwrap_or_default();

        let manager = ctx_sec.window_tokens.and_then(|win| {
            let win_usize = usize::try_from(win).ok()?;
            let policy = ContextPolicy::new(
                win_usize,
                ctx_sec.compact_at,
                ctx_sec.keep_recent_ratio,
                ctx_sec.chars_per_token,
            )
            .ok()?;
            let mut mgr = ContextManager::new(policy);
            if let Some(ref router) = self.dynamic_model {
                let r = Arc::clone(router);
                let provider: WindowProvider =
                    Arc::new(move || r.window_tokens().and_then(|v| usize::try_from(v).ok()));
                mgr = mgr.with_window_provider(provider);
            }
            Some(Arc::new(mgr))
        });

        if let Ok(mut guard) = self.cache.write() {
            *guard = Some(CachedCompactor {
                key,
                manager: manager.clone(),
                estimator,
            });
        }
        (manager, estimator)
    }

    pub fn active_policy(&self) -> Option<ContextPolicy> {
        let (manager, _) = self.get_or_build();
        manager.map(|m| m.policy())
    }
}

#[async_trait]
impl ContextCompactor for DynamicCompactor {
    fn estimate_request_tokens(
        &self,
        system: &str,
        messages: &[Message],
        tools: &[ToolSchema],
    ) -> usize {
        let (manager, estimator) = self.get_or_build();
        match manager {
            Some(mgr) => mgr.estimate_request_tokens(system, messages, tools),
            None => estimator.request_parts(system, messages, tools),
        }
    }

    async fn prepare_history(
        &self,
        model: &dyn ModelClient,
        system: &str,
        messages: &[Message],
        tools: &[ToolSchema],
        existing: Option<&CompactionRecord>,
        max_output_tokens: u32,
        force: bool,
        turn_start: usize,
    ) -> anyhow::Result<CompactedHistory> {
        let (manager, _) = self.get_or_build();
        if let Some(mgr) = manager {
            mgr.prepare_history(
                model,
                system,
                messages,
                tools,
                existing,
                max_output_tokens,
                force,
                turn_start,
            )
            .await
        } else {
            let start = existing
                .map(|r| r.first_kept.min(messages.len()))
                .unwrap_or(0);
            Ok(CompactedHistory {
                messages: messages[start..].to_vec(),
                compacted: false,
                record: existing.cloned(),
            })
        }
    }
}
