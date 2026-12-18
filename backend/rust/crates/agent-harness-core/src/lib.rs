//! # Agent Harness Core SDK
//!
//! 100% pure-Rust, platform-neutral embedding facade for the 8-layer Agent Harness Core,
//! completely free of web-admin or chat-channel plugin dependencies.
//!
//! ## 8-Layer Architecture
//!
//! The SDK re-exports each layer under a clear, collision-free module alias (bottom-up):
//!
//! 1. [`secret_cipher`] — AES-256-GCM secret sealing, unsealing, and display masking.
//! 2. [`proto`] (`agent_proto`) — Shared domain contracts, message/block wire models,
//!    and async port traits decoupling all core layers and plugins.
//! 3. [`context`] (`core_context`) — Prompt assembly, section registry, context compaction,
//!    linear-time threat/secret guards, graph validation rules, and cross-session memory.
//! 4. [`llm_tools`] (`core_llm_tools`) — Streaming LLM clients (OpenAI-compatible, Anthropic,
//!    Echo/Scripted/Replay), pre/post hook pipelines, and SSRF-guarded tool registry & executor.
//! 5. [`turn_loop`] (`core_loop`) — Multi-step turn loop engine, turn-graph walker, loop guard,
//!    history repair, retry policy, and pure case decision rules.
//! 6. [`store`] (`runtime_store`) — PostgreSQL `agent_rt` runtime stores, role/schema bootstrap,
//!    plugin SQL migrator, profile loader, settings & dynamic model router, and durable ingress/case stores.
//! 7. [`dispatch`] (`runtime_dispatch`) — Channel hub, message dispatcher, proactive outbox,
//!    live agent SSE streaming, and recent activity queries.
//! 8. [`plugins`] (`runtime_cases_plugins`) — Case engine, plugin manifest/installer, dynamic
//!    plugin host (`builtin`, `declarative`, and `exec`), plugin lifecycle manager, and UI descriptors.
//!
//! For ergonomic imports without cross-crate name ambiguity, import from [`prelude`].

pub use agent_proto as proto;
pub use core_context as context;
pub use core_llm_tools as llm_tools;
pub use core_loop as turn_loop;
pub use runtime_cases_plugins as plugins;
pub use runtime_dispatch as dispatch;
pub use runtime_store as store;
pub use secret_cipher;

/// Curated, collision-free re-exports of the most commonly used core types, traits, and helpers.
///
/// Symbols that exist in more than one core layer (such as `PromptSection`, `SectionScope`, or
/// `OBSERVER_TIMEOUT_S`) are intentionally omitted here and should be imported via their explicit
/// layer module (`context`, `store`, `dispatch`, or `plugins`).
pub mod prelude {
    pub use agent_proto::{
        AgentPlugin, Block, ChannelAdapter, ChannelHost, HookContext, InboundMessage, LlmRequest,
        MemoryBackend, Message, ModelClient, ModelRouter, ModelSettings, ObservedMessage,
        PluginBundle, PluginContext, Principal, PromptEngine, PromptEnv, Provider, Role,
        RunTurnInput, ServiceHub, SessionData, SessionStore, ToolDecision, ToolExecutorPort,
        ToolSchema, ToolSpecMeta, Tracer, TurnInfo, TurnResult, TurnRunnerPort, DEFAULT_TENANT,
    };
    pub use core_context::{
        builtin_sections, ContextManager, ContextPolicy, GuardScanner, InMemoryMemoryBackend,
        MemoryService, PromptBuilder, SecretRedactor, SectionRegistry,
    };
    pub use core_llm_tools::{
        model_from_settings, AnthropicModel, EchoModel, HookPipeline, HookSet, NetguardFetcher,
        OpenAICompatModel, ToolExecutor, ToolRegistry,
    };
    pub use core_loop::{LoopGuard, LoopGuardPolicy, RetryPolicy, TurnRunner};
    pub use runtime_cases_plugins::{
        CaseEngine, DeclarativePlugin, PluginHost, PluginInstaller, PluginManager, PluginManifest,
        PluginOrigin,
    };
    pub use runtime_dispatch::{
        build_chat_sse_stream, Activity, ChannelHub, DeliverySettings, DispatchSettings,
        Dispatcher, LiveAgent, LiveAgentSnapshot, ProactiveService,
    };
    pub use runtime_store::{
        apply_baseline_schema, bootstrap_role, load_profile, AgentDatabase, AgentSettingsStore,
        DynamicModelRouter, ModelAdmin, PostgresCaseStore, PostgresIngressStore,
        PostgresMemoryBackend, PostgresPluginDbMigrator, PostgresPluginStateStore,
        PostgresSessionLocks, PostgresSessionStore, PostgresTracer, Profile, ServiceHome,
    };
}
