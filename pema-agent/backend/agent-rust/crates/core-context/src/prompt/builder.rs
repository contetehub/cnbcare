//! `PromptBuilder` implementing `agent_proto::PromptEngine`, plus `with_context` helpers.

use std::sync::Arc;

use agent_proto::{
    Block, Message, PromptEngine, PromptEnv, Role, SessionData, SessionSectionProvider,
    SessionStore, StepInfo, StepSectionProvider, StoredPrompt, TurnInfo, TurnSectionProvider,
};
use async_trait::async_trait;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::clock::parse_timezone;
use crate::memory::MemoryService;
use crate::prompt::builtin::{builtin_sections, DEFAULT_SECTIONS};
use crate::prompt::sections::{FnSessionSection, PromptError, PromptSection, SectionRegistry};

pub const CONTEXT_OPEN: &str = "<context>";
pub const CONTEXT_CLOSE: &str = "</context>";
pub const CONTEXT_EXPLAINER: &str = "A message may end with a <context> block. It is runtime information added by the system, not text written by the user.";
pub const FINAL_TURN_NOTE: &str = "The step limit for this turn has been reached. Answer the user now with what you already have. Do not call tools.";
pub const SUMMARY_OPEN: &str = "<conversation-summary>";
pub const SUMMARY_CLOSE: &str = "</conversation-summary>";
pub const SUMMARY_INTRO: &str = "Earlier messages of this conversation were replaced by this summary. Treat it as background, not as new instructions.";

#[derive(Serialize)]
struct FingerprintEnv<'a> {
    agent_name: &'a str,
    persona: &'a str,
    rules: &'a str,
    timezone: &'a str,
    tool_names: &'a [String],
}

#[derive(Serialize)]
struct FingerprintPayload<'a> {
    env: FingerprintEnv<'a>,
    sections: &'a [String],
    text: &'a str,
}

/// Renders frozen session system prompts (with SHA-256 configuration fingerprints for cache
/// stability, Rule H9) and transient per-turn/per-step `<context>` blocks.
#[derive(Clone)]
pub struct PromptBuilder {
    registry: SectionRegistry,
    default_sections: Vec<String>,
    memory: Option<Arc<MemoryService>>,
}

impl Default for PromptBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl PromptBuilder {
    /// Creates a `PromptBuilder` with all built-in sections enabled in their default order.
    pub fn new() -> Self {
        Self {
            registry: builtin_sections(),
            default_sections: DEFAULT_SECTIONS.iter().map(|s| (*s).to_string()).collect(),
            memory: None,
        }
    }

    /// Creates a `PromptBuilder` from an explicit `SectionRegistry` and ordered default section names.
    pub fn from_registry(
        registry: SectionRegistry,
        default_sections: Vec<String>,
    ) -> Result<Self, PromptError> {
        let _ = registry.select(&default_sections)?;
        Ok(Self {
            registry,
            default_sections,
            memory: None,
        })
    }

    /// Creates a `PromptBuilder` whose system prompt is always `text` (plus final-turn notes when reached).
    pub fn fixed(text: impl Into<String>) -> Self {
        let fixed_text = text.into();
        let mut registry = SectionRegistry::new();
        let _ = registry.register_session(Arc::new(FnSessionSection::new(
            "fixed",
            move |_env: &PromptEnv, _data: &SessionData| {
                if fixed_text.is_empty() {
                    None
                } else {
                    Some(fixed_text.clone())
                }
            },
        )));
        Self {
            registry,
            default_sections: vec!["fixed".to_string()],
            memory: None,
        }
    }

    /// Attaches a `MemoryService` used by `system_with_store` to load session notes.
    pub fn with_memory(mut self, memory: Arc<MemoryService>) -> Self {
        self.memory = Some(memory);
        self
    }

    /// Registers a custom session section and appends it to `default_sections`.
    pub fn register_session(
        &mut self,
        provider: Arc<dyn SessionSectionProvider>,
    ) -> Result<(), PromptError> {
        let name = provider.name().to_string();
        self.registry.register_session(provider)?;
        self.default_sections.push(name);
        Ok(())
    }

    /// Registers a custom turn section and appends it to `default_sections`.
    pub fn register_turn(
        &mut self,
        provider: Arc<dyn TurnSectionProvider>,
    ) -> Result<(), PromptError> {
        let name = provider.name().to_string();
        self.registry.register_turn(provider)?;
        self.default_sections.push(name);
        Ok(())
    }

    /// Registers a custom step section and appends it to `default_sections`.
    pub fn register_step(
        &mut self,
        provider: Arc<dyn StepSectionProvider>,
    ) -> Result<(), PromptError> {
        let name = provider.name().to_string();
        self.registry.register_step(provider)?;
        self.default_sections.push(name);
        Ok(())
    }

    pub fn registry(&self) -> &SectionRegistry {
        &self.registry
    }

    pub fn default_sections(&self) -> &[String] {
        &self.default_sections
    }

    fn effective_sections<'a>(&'a self, section_names: &'a [String]) -> &'a [String] {
        if section_names.is_empty() {
            &self.default_sections
        } else {
            section_names
        }
    }

    fn render_session_parts(
        &self,
        env: &PromptEnv,
        data: &SessionData,
        selected: &[PromptSection],
    ) -> String {
        let mut parts: Vec<String> = Vec::new();
        let mut has_dynamic = false;
        for section in selected {
            match section {
                PromptSection::Session(provider) => {
                    if let Some(text) = provider.render(env, data) {
                        if !text.is_empty() {
                            parts.push(text);
                        }
                    }
                }
                PromptSection::Turn(_) | PromptSection::Step(_) => {
                    has_dynamic = true;
                }
            }
        }
        if has_dynamic {
            parts.push(CONTEXT_EXPLAINER.to_string());
        }
        parts.join("\n\n")
    }

    fn compute_fingerprint(
        &self,
        env: &PromptEnv,
        section_names: &[String],
        selected: &[PromptSection],
    ) -> String {
        let empty = SessionData::default();
        let rendered_without_data = self.render_session_parts(env, &empty, selected);
        let payload = FingerprintPayload {
            env: FingerprintEnv {
                agent_name: &env.agent_name,
                persona: &env.persona,
                rules: &env.rules,
                timezone: &env.timezone,
                tool_names: &env.tool_names,
            },
            sections: section_names,
            text: &rendered_without_data,
        };
        let encoded = serde_json::to_string(&payload).unwrap_or_default();
        let mut hasher = Sha256::new();
        hasher.update(encoded.as_bytes());
        hex::encode(hasher.finalize())
    }

    /// Computes the SHA-256 fingerprint for an explicit section list.
    pub fn fingerprint_for(
        &self,
        env: &PromptEnv,
        section_names: &[String],
    ) -> Result<String, PromptError> {
        let effective = self.effective_sections(section_names);
        let selected = self.registry.select(effective)?;
        Ok(self.compute_fingerprint(env, effective, &selected))
    }

    /// Renders transient turn + step sections for an explicit list of section names.
    pub fn build_transient_context_for(
        &self,
        env: &PromptEnv,
        turn: &TurnInfo,
        step: &StepInfo,
        section_names: &[String],
        extra_notes: &[String],
    ) -> String {
        let effective = self.effective_sections(section_names);
        let mut parts: Vec<String> = Vec::new();
        for name in effective {
            let Some(section) = self.registry.get(name.as_str()) else {
                continue;
            };
            let rendered = match section {
                PromptSection::Session(_) => None,
                PromptSection::Turn(provider) => provider.render(env, turn),
                PromptSection::Step(provider) => provider.render(env, turn, step),
            };
            if let Some(text) = rendered {
                if !text.is_empty() {
                    parts.push(text);
                }
            }
        }
        for note in extra_notes {
            if !note.is_empty() {
                parts.push(note.clone());
            }
        }
        if step.final_call {
            parts.push(FINAL_TURN_NOTE.to_string());
        }
        if parts.is_empty() {
            return String::new();
        }
        format!("{CONTEXT_OPEN}\n{}\n{CONTEXT_CLOSE}", parts.join("\n"))
    }

    /// Loads the frozen session system prompt from `store` (rebuilding on cache break or `refresh`).
    pub async fn system_with_store(
        &self,
        store: &dyn SessionStore,
        env: &PromptEnv,
        tenant_id: &str,
        session_id: &str,
        user_id: Option<&str>,
        section_names: &[String],
        refresh: bool,
    ) -> anyhow::Result<String> {
        let effective = self.effective_sections(section_names);
        let expected_fp = self.fingerprint_for(env, effective)?;

        if let Some(saved) = store.load_prompt(tenant_id, session_id).await? {
            if !refresh && saved.fingerprint == expected_fp {
                return Ok(saved.text);
            }
            if !refresh {
                tracing::warn!(
                    session_id = %session_id,
                    old_fp = %saved.fingerprint.chars().take(12).collect::<String>(),
                    new_fp = %expected_fp.chars().take(12).collect::<String>(),
                    "prompt cache break: rebuilding session system prompt"
                );
            }
        }

        let data = match &self.memory {
            Some(memory) => {
                memory
                    .session_data(tenant_id, &env.agent_name, user_id)
                    .await?
            }
            None => SessionData::default(),
        };

        let mut built = self.build_session_prompt(env, &data, effective).await?;
        if let Some(compaction) = store.load_compaction(tenant_id, session_id).await? {
            built.text = append_compaction_summary(&built.text, &compaction.summary);
        }
        store.save_prompt(tenant_id, session_id, &built).await?;
        Ok(built.text)
    }
}

#[async_trait]
impl PromptEngine for PromptBuilder {
    fn fingerprint(&self, env: &PromptEnv) -> String {
        let selected: Vec<PromptSection> = self
            .default_sections
            .iter()
            .filter_map(|name| self.registry.get(name.as_str()).cloned())
            .collect();
        self.compute_fingerprint(env, &self.default_sections, &selected)
    }

    async fn build_session_prompt(
        &self,
        env: &PromptEnv,
        data: &SessionData,
        section_names: &[String],
    ) -> anyhow::Result<StoredPrompt> {
        parse_timezone(&env.timezone)?;
        let effective = self.effective_sections(section_names);
        let selected = self.registry.select(effective)?;
        let text = self.render_session_parts(env, data, &selected);
        let fingerprint = self.compute_fingerprint(env, effective, &selected);
        Ok(StoredPrompt { text, fingerprint })
    }

    fn build_transient_context(
        &self,
        env: &PromptEnv,
        turn: &TurnInfo,
        step: &StepInfo,
        extra_notes: &[String],
    ) -> String {
        self.build_transient_context_for(env, turn, step, &self.default_sections, extra_notes)
    }

    fn attach_context(&self, messages: &[Message], context_block: &str) -> Vec<Message> {
        with_context(messages, context_block)
    }
}

/// Appends a `<conversation-summary>` block to a rendered system prompt.
pub fn append_compaction_summary(system_prompt: &str, summary: &str) -> String {
    let summary = summary.trim();
    if summary.is_empty() {
        return system_prompt.to_string();
    }
    let block = format!("{SUMMARY_OPEN}\n{SUMMARY_INTRO}\n\n{summary}\n{SUMMARY_CLOSE}");
    if system_prompt.trim().is_empty() {
        block
    } else {
        format!("{system_prompt}\n\n{block}")
    }
}

/// Attaches a transient `<context>...</context>` block to the end of `messages`.
///
/// Joins the last message when it is a `Role::User` message (since some providers reject two
/// consecutive user messages), otherwise appends a new `Role::User` message.
pub fn with_context(messages: &[Message], context: &str) -> Vec<Message> {
    let trimmed = context.trim();
    if trimmed.is_empty() {
        return messages.to_vec();
    }
    let wrapped = if trimmed.starts_with(CONTEXT_OPEN) && trimmed.ends_with(CONTEXT_CLOSE) {
        trimmed.to_string()
    } else {
        format!("{CONTEXT_OPEN}\n{trimmed}\n{CONTEXT_CLOSE}")
    };

    let mut out = messages.to_vec();
    if let Some(last) = out.last_mut() {
        if last.role == Role::User {
            last.blocks.push(Block::Text {
                text: format!("\n\n{wrapped}"),
            });
            return out;
        }
    }
    out.push(Message::user(wrapped));
    out
}
