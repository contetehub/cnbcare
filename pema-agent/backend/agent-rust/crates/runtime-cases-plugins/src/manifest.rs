//! Plugin manifests (`plugin.toml`, `plugin.yaml`, `plugin.yml`) and plugin discovery across
//! bundled, agent, and `/data/installed` directories.
//!
//! Supports both legacy flat manifests (existing bundled plugins: top-level `name`, `[migrations]`,
//! `[user_config.<key>]`) and structured manifests (`[plugin]`, `[database]`, `[[config]]`,
//! `runtime = "builtin" | "declarative" | "exec"`, `[[tools]]`, `[[sections]]`, `[exec]`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use runtime_store::validate_plugin_prefix;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use thiserror::Error;
use tracing::warn;

pub const PLUGIN_API: i32 = 1;
pub const TOML_MANIFEST: &str = "plugin.toml";
pub const YAML_MANIFESTS: &[&str] = &["plugin.yaml", "plugin.yml"];
pub const RESERVED_PREFIXES: &[&str] = &["agent_", "pg_"];
pub const DEFAULT_MAX_BODY_KB: usize = 64;
pub const MAX_BODY_KB_LIMIT: usize = 16 * 1024;

fn name_pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z0-9][a-z0-9_-]{0,63}$").expect("valid regex"))
}

fn tool_name_pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z][a-z0-9_.-]{0,63}$").expect("valid regex"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginErrorKind {
    NotFound,
    InvalidManifest,
    Install,
    SecretKeyMissing,
    UnsupportedRuntime,
    Load,
    Conflict,
    Config,
    Runtime,
}

#[derive(Debug, Clone, Error)]
#[error("plugin {plugin}: {message}")]
pub struct PluginError {
    pub plugin: String,
    pub message: String,
    pub kind: PluginErrorKind,
}

impl PluginError {
    pub fn new(
        plugin: impl Into<String>,
        kind: PluginErrorKind,
        message: impl Into<String>,
    ) -> Self {
        Self {
            plugin: plugin.into(),
            message: message.into(),
            kind,
        }
    }

    pub fn not_found(plugin: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(plugin, PluginErrorKind::NotFound, message)
    }

    pub fn invalid_manifest(plugin: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(plugin, PluginErrorKind::InvalidManifest, message)
    }

    pub fn install(message: impl Into<String>) -> Self {
        Self::new("install", PluginErrorKind::Install, message)
    }

    pub fn secret_key_missing(plugin: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(plugin, PluginErrorKind::SecretKeyMissing, message)
    }

    pub fn unsupported_runtime(plugin: impl Into<String>) -> Self {
        let name = plugin.into();
        Self::new(
            name,
            PluginErrorKind::UnsupportedRuntime,
            "unsupported plugin runtime; declare runtime = \"declarative\", runtime = \"exec\", or a bundled Rust plugin",
        )
    }

    pub fn load(plugin: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(plugin, PluginErrorKind::Load, message)
    }

    pub fn conflict(plugin: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(plugin, PluginErrorKind::Conflict, message)
    }

    pub fn config(plugin: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(plugin, PluginErrorKind::Config, message)
    }

    pub fn runtime(plugin: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(plugin, PluginErrorKind::Runtime, message)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginOrigin {
    Bundled,
    Agent,
    Installed,
}

impl PluginOrigin {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Bundled => "bundled",
            Self::Agent => "agent",
            Self::Installed => "installed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginRuntime {
    Builtin,
    Declarative,
    Exec,
}

impl PluginRuntime {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Declarative => "declarative",
            Self::Exec => "exec",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigFieldType {
    String,
    Number,
    Integer,
    Boolean,
}

impl Default for ConfigFieldType {
    fn default() -> Self {
        Self::String
    }
}

impl ConfigFieldType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Number => "number",
            Self::Integer => "integer",
            Self::Boolean => "boolean",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigField {
    #[serde(default, rename = "type")]
    pub field_type: ConfigFieldType,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub default: Option<Value>,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub sensitive: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigEntry {
    pub key: String,
    #[serde(default, rename = "type")]
    pub field_type: ConfigFieldType,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub default: Option<Value>,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub sensitive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiSpec {
    #[serde(default = "default_ui_dir")]
    pub dir: String,
    #[serde(default)]
    pub entry: Option<String>,
    #[serde(default)]
    pub styles: Vec<String>,
    #[serde(default)]
    pub home: bool,
}

fn default_ui_dir() -> String {
    "ui/dist".to_string()
}

impl UiSpec {
    pub fn validate(&self, plugin: &str) -> Result<(), PluginError> {
        check_relative(plugin, "ui.dir", &self.dir)?;
        if let Some(ref entry) = self.entry {
            check_relative(plugin, "ui.entry", entry)?;
        }
        for style in &self.styles {
            check_relative(plugin, "ui.styles", style)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationsSpec {
    #[serde(default = "default_migrations_dir")]
    pub dir: String,
    pub prefix: String,
}

fn default_migrations_dir() -> String {
    "migrations".to_string()
}

impl MigrationsSpec {
    pub fn validate(&self, plugin: &str) -> Result<(), PluginError> {
        check_relative(plugin, "migrations.dir", &self.dir)?;
        validate_plugin_prefix(plugin, &self.prefix)
            .map_err(|err| PluginError::invalid_manifest(plugin, err.to_string()))?;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeclarativeToolSpec {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_http_method")]
    pub method: String,
    pub url: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub query: BTreeMap<String, String>,
    #[serde(default)]
    pub body: Option<Value>,
    #[serde(default = "default_tool_parameters")]
    pub parameters: Value,
    #[serde(default = "default_tool_timeout_s")]
    pub timeout_s: f64,
    #[serde(default = "default_tool_max_result_chars")]
    pub max_result_chars: usize,
    #[serde(default = "default_tool_max_bytes")]
    pub max_bytes: usize,
    #[serde(default)]
    pub read_only: Option<bool>,
    #[serde(default)]
    pub response_path: Option<String>,
}

fn default_http_method() -> String {
    "GET".to_string()
}

fn default_tool_parameters() -> Value {
    json!({
        "type": "object",
        "properties": {},
        "additionalProperties": true
    })
}

fn default_tool_timeout_s() -> f64 {
    15.0
}

fn default_tool_max_result_chars() -> usize {
    8000
}

fn default_tool_max_bytes() -> usize {
    1024 * 1024
}

impl DeclarativeToolSpec {
    pub fn is_read_only(&self) -> bool {
        self.read_only
            .unwrap_or_else(|| self.method.eq_ignore_ascii_case("GET"))
    }

    pub fn validate(&self, plugin: &str) -> Result<(), PluginError> {
        if !tool_name_pattern().is_match(&self.name) {
            return Err(PluginError::invalid_manifest(
                plugin,
                format!("invalid declarative tool name {:?}", self.name),
            ));
        }
        let method = self.method.to_ascii_uppercase();
        if !matches!(method.as_str(), "GET" | "POST" | "PUT" | "PATCH" | "DELETE") {
            return Err(PluginError::invalid_manifest(
                plugin,
                format!("tool {}: unsupported HTTP method {:?}", self.name, self.method),
            ));
        }
        if self.url.trim().is_empty() {
            return Err(PluginError::invalid_manifest(
                plugin,
                format!("tool {}: url must not be empty", self.name),
            ));
        }
        if !self.parameters.is_object() {
            return Err(PluginError::invalid_manifest(
                plugin,
                format!("tool {}: parameters must be a JSON Schema object", self.name),
            ));
        }
        if !(self.timeout_s > 0.0 && self.timeout_s <= 120.0) {
            return Err(PluginError::invalid_manifest(
                plugin,
                format!("tool {}: timeout_s must be in (0, 120]", self.name),
            ));
        }
        if self.max_result_chars == 0 || self.max_bytes == 0 {
            return Err(PluginError::invalid_manifest(
                plugin,
                format!("tool {}: max_result_chars and max_bytes must be positive", self.name),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SectionScope {
    Session,
    Turn,
    Step,
}

impl Default for SectionScope {
    fn default() -> Self {
        Self::Session
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclarativeSectionSpec {
    pub name: String,
    #[serde(default)]
    pub scope: SectionScope,
    pub content: String,
}

impl DeclarativeSectionSpec {
    pub fn validate(&self, plugin: &str) -> Result<(), PluginError> {
        if !name_pattern().is_match(&self.name) {
            return Err(PluginError::invalid_manifest(
                plugin,
                format!("invalid prompt section name {:?}", self.name),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecSpec {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default = "default_exec_timeout_s")]
    pub timeout_s: f64,
    #[serde(default = "default_exec_startup_timeout_s")]
    pub startup_timeout_s: f64,
    #[serde(default)]
    pub cwd: Option<String>,
}

fn default_exec_timeout_s() -> f64 {
    30.0
}

fn default_exec_startup_timeout_s() -> f64 {
    10.0
}

impl ExecSpec {
    pub fn validate(&self, plugin: &str) -> Result<(), PluginError> {
        let cmd = self.command.trim();
        if cmd.is_empty() || cmd.contains('\0') {
            return Err(PluginError::invalid_manifest(
                plugin,
                "exec.command must be a non-empty command path",
            ));
        }
        if cmd.contains('/') || cmd.contains('\\') {
            // Relative paths are kept inside the plugin folder (no `..` escape).
            let normalized = cmd.replace('\\', "/");
            let trimmed = normalized.strip_prefix("./").unwrap_or(&normalized);
            check_relative(plugin, "exec.command", trimmed)?;
        }
        if let Some(ref cwd) = self.cwd {
            check_relative(plugin, "exec.cwd", cwd)?;
        }
        if !(self.timeout_s > 0.0 && self.timeout_s <= 300.0) {
            return Err(PluginError::invalid_manifest(
                plugin,
                "exec.timeout_s must be in (0, 300]",
            ));
        }
        if !(self.startup_timeout_s > 0.0 && self.startup_timeout_s <= 60.0) {
            return Err(PluginError::invalid_manifest(
                plugin,
                "exec.startup_timeout_s must be in (0, 60]",
            ));
        }
        Ok(())
    }
}

/// Normalized plugin manifest loaded from `plugin.toml`, `plugin.yaml`, or `plugin.yml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginManifest {
    pub name: String,
    pub version: String,
    pub description: String,
    pub api: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    pub runtime: Option<PluginRuntime>,
    pub requires_env: Vec<String>,
    pub requires: Vec<String>,
    pub user_config: BTreeMap<String, ConfigField>,
    pub ui: Option<UiSpec>,
    pub migrations: Option<MigrationsSpec>,
    pub max_body_kb: usize,
    pub tools: Vec<DeclarativeToolSpec>,
    pub sections: Vec<DeclarativeSectionSpec>,
    pub exec: Option<ExecSpec>,
}

impl PluginManifest {
    pub fn defaults(&self) -> Map<String, Value> {
        let mut out = Map::new();
        for (key, field) in &self.user_config {
            if let Some(ref default_val) = field.default {
                if !default_val.is_null() {
                    out.insert(key.clone(), default_val.clone());
                }
            }
        }
        out
    }

    pub fn validate(&self) -> Result<(), PluginError> {
        if !name_pattern().is_match(&self.name) {
            return Err(PluginError::invalid_manifest(
                &self.name,
                "name must use a-z, 0-9, '_' or '-' (at most 64 characters)",
            ));
        }
        if !(1..=MAX_BODY_KB_LIMIT).contains(&self.max_body_kb) {
            return Err(PluginError::invalid_manifest(
                &self.name,
                format!("max_body_kb must be between 1 and {MAX_BODY_KB_LIMIT}"),
            ));
        }
        if let Some(ref ui) = self.ui {
            ui.validate(&self.name)?;
        }
        if let Some(ref mig) = self.migrations {
            mig.validate(&self.name)?;
        }
        for tool in &self.tools {
            tool.validate(&self.name)?;
        }
        for section in &self.sections {
            section.validate(&self.name)?;
        }
        if let Some(ref exec) = self.exec {
            exec.validate(&self.name)?;
        }
        if self.runtime == Some(PluginRuntime::Exec) && self.exec.is_none() {
            return Err(PluginError::invalid_manifest(
                &self.name,
                "runtime = \"exec\" requires an [exec] section",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Default, Deserialize)]
struct RawPluginHeader {
    name: Option<String>,
    version: Option<String>,
    description: Option<String>,
    api: Option<i32>,
    entry: Option<String>,
    runtime: Option<PluginRuntime>,
    requires_env: Option<Vec<String>>,
    requires: Option<Vec<String>>,
    max_body_kb: Option<usize>,
}

/// Lenient raw manifest parser accepting both flat top-level keys (`name`, `[migrations]`,
/// `[user_config.*]`) and structured sections (`[plugin]`, `[database]`, `[[config]]`).
#[derive(Debug, Default, Deserialize)]
struct RawManifest {
    #[serde(default)]
    plugin: Option<RawPluginHeader>,
    name: Option<String>,
    version: Option<String>,
    description: Option<String>,
    api: Option<i32>,
    entry: Option<String>,
    runtime: Option<PluginRuntime>,
    #[serde(default)]
    requires_env: Vec<String>,
    #[serde(default)]
    requires: Vec<String>,
    #[serde(default)]
    user_config: BTreeMap<String, ConfigField>,
    #[serde(default)]
    config: Vec<ConfigEntry>,
    ui: Option<UiSpec>,
    migrations: Option<MigrationsSpec>,
    database: Option<MigrationsSpec>,
    max_body_kb: Option<usize>,
    #[serde(default)]
    tools: Vec<DeclarativeToolSpec>,
    #[serde(default)]
    sections: Vec<DeclarativeSectionSpec>,
    exec: Option<ExecSpec>,
}

impl RawManifest {
    fn into_manifest(self, folder_hint: &str) -> Result<PluginManifest, PluginError> {
        let hdr = self.plugin.unwrap_or_default();
        let name = hdr
            .name
            .or(self.name)
            .ok_or_else(|| PluginError::invalid_manifest(folder_hint, "missing required field 'name'"))?;
        let version = hdr
            .version
            .or(self.version)
            .unwrap_or_else(|| "0.0.0".to_string());
        let description = hdr.description.or(self.description).unwrap_or_default();
        let api = hdr.api.or(self.api).unwrap_or(PLUGIN_API);
        let entry = hdr
            .entry
            .or(self.entry)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let runtime = hdr.runtime.or(self.runtime);

        let mut requires_env = hdr.requires_env.unwrap_or_default();
        for env_name in self.requires_env {
            if !requires_env.contains(&env_name) {
                requires_env.push(env_name);
            }
        }
        let mut requires = hdr.requires.unwrap_or_default();
        for req in self.requires {
            if !requires.contains(&req) {
                requires.push(req);
            }
        }

        let mut user_config = self.user_config;
        for entry_cfg in self.config {
            if entry_cfg.key.trim().is_empty() {
                return Err(PluginError::invalid_manifest(
                    &name,
                    "[[config]] entry has empty key",
                ));
            }
            user_config.insert(
                entry_cfg.key,
                ConfigField {
                    field_type: entry_cfg.field_type,
                    title: entry_cfg.title,
                    description: entry_cfg.description,
                    default: entry_cfg.default,
                    required: entry_cfg.required,
                    sensitive: entry_cfg.sensitive,
                },
            );
        }

        let migrations = self.migrations.or(self.database);
        let max_body_kb = hdr
            .max_body_kb
            .or(self.max_body_kb)
            .unwrap_or(DEFAULT_MAX_BODY_KB);

        let manifest = PluginManifest {
            name,
            version,
            description,
            api,
            entry,
            runtime,
            requires_env,
            requires,
            user_config,
            ui: self.ui,
            migrations,
            max_body_kb,
            tools: self.tools,
            sections: self.sections,
            exec: self.exec,
        };
        manifest.validate()?;
        Ok(manifest)
    }
}

#[derive(Debug, Clone)]
pub struct PluginSource {
    pub manifest: PluginManifest,
    pub folder: PathBuf,
    pub origin: PluginOrigin,
}

impl PluginSource {
    pub fn name(&self) -> &str {
        &self.manifest.name
    }

    pub fn entry_path(&self) -> Option<PathBuf> {
        self.manifest.entry.as_ref().map(|e| self.folder.join(e))
    }

    pub fn has_unsupported_entry(&self) -> bool {
        self.manifest.entry.is_some()
    }
}

#[derive(Debug, Clone, Default)]
pub struct Discovery {
    pub plugins: BTreeMap<String, PluginSource>,
    pub broken: BTreeMap<String, String>,
}

/// Reads `plugin.toml` (winning if both exist) or `plugin.yaml` / `plugin.yml` from `folder`.
/// Returns `Ok(None)` if the folder contains no manifest file.
pub fn read_manifest(folder: &Path) -> Result<Option<PluginManifest>, PluginError> {
    let hint = folder
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("plugin");

    let toml_file = folder.join(TOML_MANIFEST);
    let yaml_file = YAML_MANIFESTS
        .iter()
        .map(|n| folder.join(n))
        .find(|p| p.is_file());

    let raw: RawManifest = if toml_file.is_file() {
        if let Some(ref yf) = yaml_file {
            warn!(
                folder = %folder.display(),
                yaml = %yf.display(),
                "folder has both plugin.toml and YAML manifest; using plugin.toml"
            );
        }
        let text = fs::read_to_string(&toml_file).map_err(|err| {
            PluginError::invalid_manifest(hint, format!("cannot read {TOML_MANIFEST}: {err}"))
        })?;
        toml::from_str(&text).map_err(|err| {
            PluginError::invalid_manifest(hint, format!("TOML parse error: {err}"))
        })?
    } else if let Some(yf) = yaml_file {
        let text = fs::read_to_string(&yf).map_err(|err| {
            PluginError::invalid_manifest(hint, format!("cannot read {}: {err}", yf.display()))
        })?;
        let val: serde_yaml::Value = serde_yaml::from_str(&text).map_err(|err| {
            PluginError::invalid_manifest(hint, format!("YAML parse error: {err}"))
        })?;
        if !val.is_mapping() {
            return Err(PluginError::invalid_manifest(
                hint,
                "the manifest must be a table of keys",
            ));
        }
        serde_yaml::from_value(val).map_err(|err| {
            PluginError::invalid_manifest(hint, format!("YAML schema error: {err}"))
        })?
    } else {
        return Ok(None);
    };

    let manifest = raw.into_manifest(hint)?;
    Ok(Some(manifest))
}

/// Discovers all plugin folders one level deep under each `(origin, root)` pair.
/// A duplicate plugin name across roots returns a [`PluginErrorKind::Conflict`] error.
pub fn discover(roots: &[(PluginOrigin, PathBuf)]) -> Result<Discovery, PluginError> {
    let mut plugins: BTreeMap<String, PluginSource> = BTreeMap::new();
    let mut broken: BTreeMap<String, String> = BTreeMap::new();

    for (origin, root) in roots {
        if !root.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        let mut folders: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|entry| entry.path()))
            .filter(|p| {
                p.is_dir()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| !n.starts_with('.') && !n.starts_with('_'))
            })
            .collect();
        folders.sort();

        for folder in folders {
            let folder_name = folder
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("plugin")
                .to_string();

            let manifest = match read_manifest(&folder) {
                Ok(Some(m)) => m,
                Ok(None) => continue,
                Err(err) => {
                    broken.insert(folder_name, format!("{}: {}", folder.display(), err.message));
                    continue;
                }
            };

            if manifest.api != PLUGIN_API {
                broken.insert(
                    manifest.name.clone(),
                    format!(
                        "{}: plugin API {}, this service speaks {PLUGIN_API}",
                        folder.display(),
                        manifest.api
                    ),
                );
                continue;
            }

            if let Some(known) = plugins.get(&manifest.name) {
                return Err(PluginError::conflict(
                    manifest.name.clone(),
                    format!(
                        "found twice: {} and {}",
                        known.folder.display(),
                        folder.display()
                    ),
                ));
            }

            plugins.insert(
                manifest.name.clone(),
                PluginSource {
                    manifest,
                    folder,
                    origin: *origin,
                },
            );
        }
    }

    Ok(Discovery { plugins, broken })
}

pub fn check_relative(plugin: &str, field: &str, path: &str) -> Result<(), PluginError> {
    let normalized = path.replace('\\', "/");
    if path.is_empty()
        || path.starts_with('/')
        || path.starts_with('\\')
        || path.contains(':')
        || normalized
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(PluginError::invalid_manifest(
            plugin,
            format!("{field}: {path:?} must be a plain path inside the plugin's folder"),
        ));
    }
    Ok(())
}
