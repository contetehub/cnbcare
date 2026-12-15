//! Pure-Rust LLM streaming adapters (OpenAI/DeepSeek, Anthropic, Echo, Scripted, Replay),
//! tool registry/executor with Law L6 SSRF netguard & built-in tools, and security hooks.

pub use agent_proto::*;

pub mod hooks;
pub mod model;
pub mod tools;

pub use hooks::{
    injection_guard, result_warning, scan_for_threats, secret_redactor, secret_redactor_from_env,
    DefaultGuardScanner, HookPipeline, HookSet, InjectionGuardHook, ResultWarningHook,
    SecretRedactor, SecretRedactorHook, ThreatScope, ToolDeny,
};
pub use model::{
    anthropic_reasoning, calls, classify_anthropic_error, classify_openai_error,
    mentions_context_overflow, model_from_settings, openai_reasoning, reply, retry_after_seconds,
    shorten, to_anthropic_messages, to_anthropic_system, to_anthropic_tools, to_openai_messages,
    to_openai_tools, tool_call, AnthropicConfig, AnthropicModel, AnthropicReasoning,
    AnthropicStreamAssembler, Call, Cassette, CassetteError, CassetteWriter, EchoModel, Header,
    OpenAICompatConfig, OpenAICompatModel, OpenAIReasoning, OpenAIStreamAssembler, RecordedError,
    RecordingModel, ReplayModel, RequestSummary, ScriptStep, ScriptedModel, SseEvent, SseParser,
    SseReader, SseStreamError, StreamDeltaKind, Turn,
};
pub use tools::{
    bound_detail, clean_hidden, describe_time, fetch, fetch_with_resolver, html_to_text, is_public,
    is_public_ip, is_public_ipv4, is_public_ipv6, make_get_datetime_tool, make_web_fetch_tool,
    make_web_search_tool, parse_results, public_address, system_resolver, truncate_text,
    validate_tool_spec, wrap_untrusted, ClockFn, DnsResolver, FetchError, FetchErrorKind,
    FetchOptions, Fetched, Fetcher, GetDatetimeTool, NetguardFetcher, Page, SearchResult,
    SystemDnsResolver, ToolExecutor, ToolRegistry, WebFetchTool, WebSearchTool,
};
