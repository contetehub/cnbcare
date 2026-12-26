//! Agent profile loader: reads `agents/<name>/agent.toml`, `SOUL.md`, `AGENTS.md`
//! and substitutes `{{var}}` placeholders from `[agent.variables]`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use agent_proto::{
    LoopConfig, MemoryLimits, ModelSettings, OpenAIDialect, PromptEnv, Provider, ReasoningEffort,
};
use anyhow::{bail, Context};
use regex::Regex;
use serde::de;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

fn de_f64<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: Deserializer<'de>,
{
    struct F64Visitor;
    impl<'de> de::Visitor<'de> for F64Visitor {
        type Value = f64;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a float or integer number")
        }
        fn visit_f64<E: de::Error>(self, v: f64) -> Result<f64, E> {
            Ok(v)
        }
        fn visit_i64<E: de::Error>(self, v: i64) -> Result<f64, E> {
            Ok(v as f64)
        }
        fn visit_u64<E: de::Error>(self, v: u64) -> Result<f64, E> {
            Ok(v as f64)
        }
    }
    deserializer.deserialize_any(F64Visitor)
}

pub const PROFILE_FILE: &str = "agent.toml";
pub const SOUL_FILE: &str = "SOUL.md";
pub const RULES_FILE: &str = "AGENTS.md";

pub const DEFAULT_CHARS_PER_TOKEN: f64 = 4.0;
pub const DEFAULT_AGENT_NOTES_CHARS: usize = 2200;
pub const DEFAULT_USER_NOTES_CHARS: usize = 1375;
pub const DEFAULT_MAX_PARALLEL: usize = 4;
pub const DEFAULT_MAX_CALLS_PER_STEP: usize = 8;

pub const DEFAULT_SECTIONS: &[&str] = &[
    "identity",
    "rules",
    "tool_usage",
    "memory",
    "user_memory",
    "environment",
    "status",
];

fn variable_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{\{\s*([a-z][a-z0-9_]*)\s*\}\}").expect("valid regex"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueMode {
    Followup,
    Collect,
    Steer,
}

impl Default for QueueMode {
    fn default() -> Self {
        Self::Steer
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentSection {
    pub name: String,
    #[serde(default)]
    pub system_prompt: String,
    #[serde(default)]
    pub rules: String,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default = "default_timezone")]
    pub timezone: String,
    #[serde(default)]
    pub failure_reply: String,
    #[serde(default)]
    pub variables: BTreeMap<String, String>,
    #[serde(default)]
    pub persona_template: String,
    #[serde(default)]
    pub rules_template: String,
    /// true = hồ sơ bắt buộc có nhân sự (plugin có role); thiếu thì agent không khởi động. Mặc định false để mọi hồ sơ hiện có giữ nguyên hành vi.
    #[serde(default)]
    pub require_roles: bool,
}

fn default_timezone() -> String {
    "UTC".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelSection {
    #[serde(default = "default_provider")]
    pub provider: Provider,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default = "default_timeout_s", deserialize_with = "de_f64")]
    pub timeout_s: f64,
    #[serde(default)]
    pub reasoning: Option<ReasoningEffort>,
    #[serde(default)]
    pub dialect: Option<OpenAIDialect>,
}

impl Default for ModelSection {
    fn default() -> Self {
        Self {
            provider: default_provider(),
            model: String::new(),
            base_url: String::new(),
            timeout_s: default_timeout_s(),
            reasoning: None,
            dialect: None,
        }
    }
}

fn default_provider() -> Provider {
    Provider::OpenaiCompatible
}

fn default_timeout_s() -> f64 {
    120.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelWait {
    #[serde(deserialize_with = "de_f64")]
    pub debounce_s: f64,
    #[serde(deserialize_with = "de_f64")]
    pub max_wait_s: f64,
}

impl ChannelWait {
    pub fn validate(&self) -> anyhow::Result<()> {
        if !(0.0..=30.0).contains(&self.debounce_s) {
            bail!("debounce_s must be between 0 and 30");
        }
        if !(0.0..=60.0).contains(&self.max_wait_s) {
            bail!("max_wait_s must be between 0 and 60");
        }
        if self.max_wait_s < self.debounce_s {
            bail!("max_wait_s must be at least debounce_s");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoopSection {
    #[serde(default = "default_max_steps")]
    pub max_steps: usize,
    #[serde(default = "default_max_output_tokens")]
    pub max_output_tokens: u32,
    #[serde(default = "default_max_turn_s", deserialize_with = "de_f64")]
    pub max_turn_s: f64,
    #[serde(default)]
    pub max_turn_tokens: Option<i64>,
    #[serde(default = "default_repeat_thresholds")]
    pub repeat_thresholds: Vec<usize>,
    #[serde(default = "default_stop_after_repeats")]
    pub stop_after_repeats: Option<usize>,
    #[serde(default = "default_error_streak_remind")]
    pub error_streak_remind: Option<usize>,
    #[serde(default = "default_error_streak_stop")]
    pub error_streak_stop: Option<usize>,
    #[serde(default)]
    pub queue_mode: QueueMode,
    #[serde(default)]
    pub queue_by_channel: BTreeMap<String, QueueMode>,
    #[serde(default = "default_queue_debounce_s", deserialize_with = "de_f64")]
    pub queue_debounce_s: f64,
    #[serde(default = "default_queue_max_wait_s", deserialize_with = "de_f64")]
    pub queue_max_wait_s: f64,
    #[serde(default = "default_queue_max_batch")]
    pub queue_max_batch: usize,
    #[serde(default)]
    pub queue_wait_by_prefix: BTreeMap<String, ChannelWait>,
    #[serde(default = "default_queue_typing_hold_s", deserialize_with = "de_f64")]
    pub queue_typing_hold_s: f64,
    #[serde(default = "default_queue_typing_max_wait_s", deserialize_with = "de_f64")]
    pub queue_typing_max_wait_s: f64,
}

impl Default for LoopSection {
    fn default() -> Self {
        Self {
            max_steps: default_max_steps(),
            max_output_tokens: default_max_output_tokens(),
            max_turn_s: default_max_turn_s(),
            max_turn_tokens: None,
            repeat_thresholds: default_repeat_thresholds(),
            stop_after_repeats: default_stop_after_repeats(),
            error_streak_remind: default_error_streak_remind(),
            error_streak_stop: default_error_streak_stop(),
            queue_mode: QueueMode::Steer,
            queue_by_channel: BTreeMap::new(),
            queue_debounce_s: default_queue_debounce_s(),
            queue_max_wait_s: default_queue_max_wait_s(),
            queue_max_batch: default_queue_max_batch(),
            queue_wait_by_prefix: BTreeMap::new(),
            queue_typing_hold_s: default_queue_typing_hold_s(),
            queue_typing_max_wait_s: default_queue_typing_max_wait_s(),
        }
    }
}

fn default_max_steps() -> usize {
    6
}
fn default_max_output_tokens() -> u32 {
    2048
}
fn default_max_turn_s() -> f64 {
    300.0
}
fn default_repeat_thresholds() -> Vec<usize> {
    vec![3, 5, 8]
}
fn default_stop_after_repeats() -> Option<usize> {
    Some(10)
}
fn default_error_streak_remind() -> Option<usize> {
    Some(3)
}
fn default_error_streak_stop() -> Option<usize> {
    Some(5)
}
fn default_queue_debounce_s() -> f64 {
    0.8
}
fn default_queue_max_wait_s() -> f64 {
    3.0
}
fn default_queue_max_batch() -> usize {
    20
}
fn default_queue_typing_hold_s() -> f64 {
    5.0
}
fn default_queue_typing_max_wait_s() -> f64 {
    30.0
}

impl LoopSection {
    pub fn validate(&self) -> anyhow::Result<()> {
        if !(1..=50).contains(&self.max_steps) {
            bail!("loop.max_steps must be between 1 and 50");
        }
        if self.max_output_tokens < 64 {
            bail!("loop.max_output_tokens must be at least 64");
        }
        if self.max_turn_s <= 0.0 {
            bail!("loop.max_turn_s must be greater than 0");
        }
        if let Some(tokens) = self.max_turn_tokens {
            if tokens <= 0 {
                bail!("loop.max_turn_tokens must be greater than 0");
            }
        }
        if let (Some(stop), Some(&last)) = (self.stop_after_repeats, self.repeat_thresholds.last()) {
            if stop <= last {
                bail!("loop.stop_after_repeats ({stop}) must be greater than last repeat_threshold ({last})");
            }
        }
        if let (Some(remind), Some(stop)) = (self.error_streak_remind, self.error_streak_stop) {
            if stop <= remind {
                bail!("loop.error_streak_stop ({stop}) must be greater than error_streak_remind ({remind})");
            }
        }
        if !(0.0..=10.0).contains(&self.queue_debounce_s) {
            bail!("loop.queue_debounce_s must be between 0 and 10");
        }
        if !(0.0..=30.0).contains(&self.queue_max_wait_s) {
            bail!("loop.queue_max_wait_s must be between 0 and 30");
        }
        if !(1..=100).contains(&self.queue_max_batch) {
            bail!("loop.queue_max_batch must be between 1 and 100");
        }
        if !(0.0..=30.0).contains(&self.queue_typing_hold_s) {
            bail!("loop.queue_typing_hold_s must be between 0 and 30");
        }
        if !(0.0..=120.0).contains(&self.queue_typing_max_wait_s) {
            bail!("loop.queue_typing_max_wait_s must be between 0 and 120");
        }
        if self.queue_max_wait_s < self.queue_debounce_s {
            bail!("queue_max_wait_s must be at least queue_debounce_s");
        }
        if self.queue_typing_max_wait_s < self.queue_max_wait_s {
            bail!("queue_typing_max_wait_s must be at least queue_max_wait_s");
        }
        for (prefix, wait) in &self.queue_wait_by_prefix {
            wait.validate()
                .with_context(|| format!("loop.queue_wait_by_prefix[{prefix:?}]"))?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptSection {
    #[serde(default = "default_sections")]
    pub sections: Vec<String>,
}

impl Default for PromptSection {
    fn default() -> Self {
        Self {
            sections: default_sections(),
        }
    }
}

fn default_sections() -> Vec<String> {
    DEFAULT_SECTIONS.iter().map(|s| (*s).to_string()).collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextSection {
    #[serde(default)]
    pub window_tokens: Option<i64>,
    #[serde(default = "default_compact_at", deserialize_with = "de_f64")]
    pub compact_at: f64,
    #[serde(default = "default_keep_recent_ratio", deserialize_with = "de_f64")]
    pub keep_recent_ratio: f64,
    #[serde(default = "default_chars_per_token", deserialize_with = "de_f64")]
    pub chars_per_token: f64,
}

impl Default for ContextSection {
    fn default() -> Self {
        Self {
            window_tokens: None,
            compact_at: default_compact_at(),
            keep_recent_ratio: default_keep_recent_ratio(),
            chars_per_token: default_chars_per_token(),
        }
    }
}

fn default_compact_at() -> f64 {
    0.75
}
fn default_keep_recent_ratio() -> f64 {
    0.20
}
fn default_chars_per_token() -> f64 {
    DEFAULT_CHARS_PER_TOKEN
}

impl ContextSection {
    pub fn validate(&self) -> anyhow::Result<()> {
        if let Some(w) = self.window_tokens {
            if w <= 0 {
                bail!("context.window_tokens must be greater than 0");
            }
        }
        if !(self.compact_at > 0.0 && self.compact_at <= 1.0) {
            bail!("context.compact_at must be in (0, 1]");
        }
        if !(self.keep_recent_ratio >= 0.0 && self.keep_recent_ratio < 1.0) {
            bail!("context.keep_recent_ratio must be in [0, 1)");
        }
        if self.chars_per_token <= 0.0 {
            bail!("context.chars_per_token must be greater than 0");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemorySection {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_agent_chars")]
    pub agent_chars: usize,
    #[serde(default = "default_user_chars")]
    pub user_chars: usize,
}

impl Default for MemorySection {
    fn default() -> Self {
        Self {
            enabled: false,
            agent_chars: default_agent_chars(),
            user_chars: default_user_chars(),
        }
    }
}

fn default_agent_chars() -> usize {
    DEFAULT_AGENT_NOTES_CHARS
}
fn default_user_chars() -> usize {
    DEFAULT_USER_NOTES_CHARS
}

impl MemorySection {
    pub fn validate(&self) -> anyhow::Result<()> {
        if !(100..=20_000).contains(&self.agent_chars) {
            bail!("memory.agent_chars must be between 100 and 20000");
        }
        if !(100..=20_000).contains(&self.user_chars) {
            bail!("memory.user_chars must be between 100 and 20000");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuardsSection {
    #[serde(default = "default_true")]
    pub injection_scan: bool,
    #[serde(default = "default_true")]
    pub redact_secrets: bool,
    #[serde(default = "default_true")]
    pub warn_tool_results: bool,
    #[serde(default = "default_max_parallel_tools")]
    pub max_parallel_tools: usize,
    #[serde(default = "default_max_tool_calls_per_step")]
    pub max_tool_calls_per_step: usize,
}

impl Default for GuardsSection {
    fn default() -> Self {
        Self {
            injection_scan: true,
            redact_secrets: true,
            warn_tool_results: true,
            max_parallel_tools: default_max_parallel_tools(),
            max_tool_calls_per_step: default_max_tool_calls_per_step(),
        }
    }
}

fn default_true() -> bool {
    true
}
fn default_max_parallel_tools() -> usize {
    DEFAULT_MAX_PARALLEL
}
fn default_max_tool_calls_per_step() -> usize {
    DEFAULT_MAX_CALLS_PER_STEP
}

impl GuardsSection {
    pub fn validate(&self) -> anyhow::Result<()> {
        if !(1..=32).contains(&self.max_parallel_tools) {
            bail!("guards.max_parallel_tools must be between 1 and 32");
        }
        if !(1..=64).contains(&self.max_tool_calls_per_step) {
            bail!("guards.max_tool_calls_per_step must be between 1 and 64");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginsSection {
    #[serde(default)]
    pub enabled: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl PluginsSection {
    pub fn config(&self, name: &str) -> anyhow::Result<Map<String, Value>> {
        match self.extra.get(name) {
            None => Ok(Map::new()),
            Some(Value::Object(map)) => Ok(map.clone()),
            Some(_) => bail!("[plugins.{name}] must be a table of settings"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub agent: AgentSection,
    #[serde(default)]
    pub model: ModelSection,
    #[serde(default)]
    pub prompt: PromptSection,
    #[serde(default)]
    pub context: ContextSection,
    #[serde(default)]
    pub memory: MemorySection,
    #[serde(default)]
    pub guards: GuardsSection,
    #[serde(default)]
    pub plugins: PluginsSection,
    #[serde(default, rename = "loop")]
    pub loop_section: LoopSection,
    #[serde(skip)]
    folder: Option<PathBuf>,
}

impl Profile {
    pub fn folder(&self) -> Option<&Path> {
        self.folder.as_deref()
    }

    pub fn with_folder(mut self, folder: PathBuf) -> Self {
        self.folder = Some(folder);
        self
    }

    pub fn plugins_dir(&self) -> Option<PathBuf> {
        self.folder.as_ref().map(|f| f.join("plugins"))
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        if self.agent.failure_reply.chars().count() > 1000 {
            bail!("agent.failure_reply holds at most 1000 characters");
        }
        if self.model.timeout_s <= 0.0 {
            bail!("model.timeout_s must be greater than 0");
        }
        self.loop_section.validate()?;
        self.context.validate()?;
        self.memory.validate()?;
        self.guards.validate()?;
        for (name, val) in &self.plugins.extra {
            if !val.is_object() {
                bail!("[plugins.{name}] must be a table of settings");
            }
        }
        Ok(())
    }

    pub fn loop_config(&self, reasoning: Option<ReasoningEffort>) -> LoopConfig {
        let defaults = LoopConfig::default();
        LoopConfig {
            max_steps: self.loop_section.max_steps,
            max_output_tokens: self.loop_section.max_output_tokens,
            reasoning: reasoning.or(self.model.reasoning),
            max_parallel_tools: self.guards.max_parallel_tools,
            max_tool_calls_per_step: self.guards.max_tool_calls_per_step,
            max_turn_s: Some(self.loop_section.max_turn_s),
            max_turn_tokens: self.loop_section.max_turn_tokens,
            retry_max_attempts: defaults.retry_max_attempts,
            retry_base_delay_s: defaults.retry_base_delay_s,
            retry_max_delay_s: defaults.retry_max_delay_s,
            repeat_thresholds: self.loop_section.repeat_thresholds.clone(),
            stop_after_repeats: self
                .loop_section
                .stop_after_repeats
                .unwrap_or(defaults.stop_after_repeats),
            error_streak_remind: self
                .loop_section
                .error_streak_remind
                .unwrap_or(defaults.error_streak_remind),
            error_streak_stop: self
                .loop_section
                .error_streak_stop
                .unwrap_or(defaults.error_streak_stop),
        }
    }

    pub fn memory_limits(&self) -> MemoryLimits {
        MemoryLimits {
            agent_chars: self.memory.agent_chars,
            user_chars: self.memory.user_chars,
        }
    }

    pub fn prompt_env(&self) -> PromptEnv {
        PromptEnv {
            agent_name: self.agent.name.clone(),
            persona: self.agent.system_prompt.clone(),
            timezone: self.agent.timezone.clone(),
            tool_names: self.agent.tools.clone(),
            rules: self.agent.rules.clone(),
        }
    }

    pub fn resolve_model_settings(&self) -> ModelSettings {
        ModelSettings {
            provider: self.model.provider,
            model: self.model.model.clone(),
            api_key: String::new(),
            base_url: if self.model.base_url.is_empty() {
                None
            } else {
                Some(self.model.base_url.clone())
            },
            timeout_s: self.model.timeout_s,
            reasoning: self.model.reasoning,
            dialect: self.model.dialect,
            window_tokens: self.context.window_tokens,
        }
    }
}

/// Loads an agent profile from either a folder containing `agent.toml` or a direct path to a TOML file.
/// Reads `SOUL.md` and `AGENTS.md` next to it, keeps their templates, and fills `{{variables}}`.
pub fn load_profile(path: impl AsRef<Path>) -> anyhow::Result<Profile> {
    let path = path.as_ref();
    let (folder, file) = if path.is_dir() {
        (path.to_path_buf(), path.join(PROFILE_FILE))
    } else {
        let parent = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        (parent, path.to_path_buf())
    };

    let content = fs::read_to_string(&file)
        .with_context(|| format!("failed to read profile file {}", file.display()))?;
    let mut profile: Profile = toml::from_str(&content)
        .with_context(|| format!("failed to parse profile TOML {}", file.display()))?;
    profile.validate()?;

    let soul = read_markdown(&folder.join(SOUL_FILE))?;
    let rules = read_markdown(&folder.join(RULES_FILE))?;

    if soul.is_some() && !profile.agent.system_prompt.is_empty() {
        bail!(
            "{}: give the persona in {SOUL_FILE} or in system_prompt, not both",
            folder.display()
        );
    }
    if rules.is_some() && !profile.agent.rules.is_empty() {
        bail!(
            "{}: give the rules in {RULES_FILE} or in rules, not both",
            folder.display()
        );
    }

    let (persona_where, persona_text) = match soul {
        Some(text) => (SOUL_FILE, text),
        None => ("system_prompt", profile.agent.system_prompt.clone()),
    };
    let (rules_where, rules_text) = match rules {
        Some(text) => (RULES_FILE, text),
        None => ("rules", profile.agent.rules.clone()),
    };

    let persona = fill_variables(&persona_text, &profile.agent.variables, persona_where)?;
    let working = fill_variables(&rules_text, &profile.agent.variables, rules_where)?;

    profile.agent.system_prompt = persona;
    profile.agent.rules = working;
    profile.agent.persona_template = persona_text;
    profile.agent.rules_template = rules_text;

    Ok(profile.with_folder(folder))
}

fn read_markdown(path: &Path) -> anyhow::Result<Option<String>> {
    if !path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    Ok(Some(text.trim_start_matches('\u{feff}').to_string()))
}

/// Replaces every `{{name}}` in `text` with `variables[name]`.
/// Errors if any referenced variable is missing so placeholders never leak to the LLM.
pub fn fill_variables(
    text: &str,
    variables: &BTreeMap<String, String>,
    where_label: &str,
) -> anyhow::Result<String> {
    let re = variable_regex();
    let mut missing = BTreeSet::new();
    for caps in re.captures_iter(text) {
        let name = &caps[1];
        if !variables.contains_key(name) {
            missing.insert(name.to_string());
        }
    }
    if !missing.is_empty() {
        let names = missing.into_iter().collect::<Vec<_>>().join(", ");
        bail!(
            "{where_label}: no value for {names}; set it under [agent.variables] in {PROFILE_FILE}"
        );
    }
    let replaced = re.replace_all(text, |caps: &regex::Captures<'_>| {
        variables
            .get(&caps[1])
            .cloned()
            .unwrap_or_default()
    });
    Ok(replaced.into_owned())
}
