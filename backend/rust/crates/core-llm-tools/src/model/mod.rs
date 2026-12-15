pub mod anthropic;
pub mod errors;
pub mod openai_compat;
pub mod reasoning;
pub mod replay;
pub mod scripted;
pub mod sse;

use std::sync::Arc;

use agent_proto::{ModelClient, ModelError, ModelSettings, Provider};

pub use anthropic::{
    to_anthropic_messages, to_anthropic_system, to_anthropic_tools, AnthropicConfig,
    AnthropicModel, AnthropicStreamAssembler, ANTHROPIC, EMPTY_REPLY,
};
pub use errors::{
    classify_anthropic_error, classify_anthropic_reqwest_error, classify_openai_error,
    classify_openai_reqwest_error, mentions_context_overflow, retry_after_seconds, shorten,
    CONTEXT_OVERFLOW_MARKERS, ERROR_MESSAGE_LIMIT, MAX_RETRY_AFTER_S,
};
pub use openai_compat::{
    to_openai_messages, to_openai_tools, OpenAICompatConfig, OpenAICompatModel,
    OpenAIStreamAssembler, DEEPSEEK, OPENAI,
};
pub use reasoning::{
    anthropic_reasoning, openai_reasoning, AnthropicReasoning, OpenAIReasoning,
};
pub use replay::{
    Call, Cassette, CassetteError, CassetteWriter, Header, RecordedError, RecordingModel,
    ReplayModel, RequestSummary, StreamDeltaKind, Turn, CASSETTE_FORMAT, USER_TEXT_CHARS,
};
pub use scripted::{calls, reply, tool_call, EchoModel, ScriptStep, ScriptedModel};
pub use sse::{SseEvent, SseParser, SseReader, SseStreamError};

/// Build a concrete `ModelClient` from `agent_proto::ModelSettings`.
pub fn model_from_settings(settings: &ModelSettings) -> Result<Arc<dyn ModelClient>, ModelError> {
    match settings.provider {
        Provider::OpenaiCompatible => {
            let cfg = OpenAICompatConfig::from_settings(settings);
            Ok(Arc::new(OpenAICompatModel::new(cfg)?))
        }
        Provider::Anthropic => {
            let cfg = AnthropicConfig::from_settings(settings);
            Ok(Arc::new(AnthropicModel::new(cfg)?))
        }
    }
}
