//! Plugin host & background job supervisor.
//!
//! Hosts bundled Rust [`AgentPlugin`] implementations alongside dynamic plugins
//! (`runtime = "declarative"` and `runtime = "exec"`), applies plugin SQL migrations, validates
//! cross-plugin uniqueness, tracks live contributions, and supervises background jobs.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use agent_proto::{
    valid_channel_name, AgentPlugin, Authenticator, CaseServicePort, CaseSpec, ChannelAdapter,
    ChannelHost, ChatHistoryReader, MessageObserver, ModelRouter, ObservedMessage,
    PluginBackgroundJob, PluginBundle, PluginContext, PluginDbMigrator, PostModelHook,
    PostToolHook, PreModelHook, PreToolHook, ProactiveSender, RoleEntry, ServiceHub,
    SessionSectionProvider, StepSectionProvider, ToolHandler, TurnGraphSpec, TurnSectionProvider,
};
use axum::Router;
use core_loop::graph_rules::{check_case_spec, check_turn_graph_spec};
use runtime_store::{load_migration_files_from_dir, PostgresPluginRecords};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::PgPool;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::dynamic::{load_exec_plugin, resolve_runtime, DeclarativePlugin, ExecClient, ResolvedRuntime};
use crate::manifest::{PluginError, PluginSource, UiSpec, DEFAULT_MAX_BODY_KB};

pub const RESERVED_CHANNELS: &[&str] = &["http", "cli"];
pub const OBSERVER_TIMEOUT_S: f64 = 10.0;
pub const MAX_JOB_ERROR_CHARS: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteKind {
    Admin,
    Hooks,
}

impl RouteKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Hooks => "hooks",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginStatus {
    pub name: String,
    pub version: String,
    pub origin: String,
    pub folder: String,
    pub description: String,
    pub runtime: String,
    pub enabled: bool,
    pub tools: Vec<String>,
    pub sections: Vec<String>,
    pub hooks: Vec<String>,
    pub channels: Vec<String>,
    pub jobs: Vec<String>,
    pub routes: Vec<String>,
}

/// Snapshot of everything currently registered by enabled plugins, in deterministic plugin order.
#[derive(Default, Clone)]
pub struct Contributions {
    pub tools: Vec<Arc<dyn ToolHandler>>,
    pub session_sections: Vec<Arc<dyn SessionSectionProvider>>,
    pub turn_sections: Vec<Arc<dyn TurnSectionProvider>>,
    pub step_sections: Vec<Arc<dyn StepSectionProvider>>,
    pub pre_model_hooks: Vec<Arc<dyn PreModelHook>>,
    pub post_model_hooks: Vec<Arc<dyn PostModelHook>>,
    pub pre_tool_hooks: Vec<Arc<dyn PreToolHook>>,
    pub post_tool_hooks: Vec<Arc<dyn PostToolHook>>,
    pub authenticators: Vec<Arc<dyn Authenticator>>,
    pub observers: Vec<Arc<dyn MessageObserver>>,
    pub channels: Vec<Arc<dyn ChannelAdapter>>,
    pub turn_graph: Option<Arc<TurnGraphSpec>>,
    pub cases: Vec<(String, Arc<CaseSpec>)>,
    pub jobs: Vec<PluginBackgroundJob>,
    pub roles: Vec<RoleEntry>,
}

struct LoadedPlugin {
    source: PluginSource,
    runtime: ResolvedRuntime,
    bundle: PluginBundle,
    exec_client: Option<ExecClient>,
}

impl LoadedPlugin {
    fn section_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        names.extend(
            self.bundle
                .session_sections
                .iter()
                .map(|s| s.name().to_string()),
        );
        names.extend(
            self.bundle
                .turn_sections
                .iter()
                .map(|s| s.name().to_string()),
        );
        names.extend(
            self.bundle
                .step_sections
                .iter()
                .map(|s| s.name().to_string()),
        );
        names
    }

    fn hook_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        names.extend(self.bundle.pre_model_hooks.iter().map(|h| h.name().to_string()));
        names.extend(self.bundle.post_model_hooks.iter().map(|h| h.name().to_string()));
        names.extend(self.bundle.pre_tool_hooks.iter().map(|h| h.name().to_string()));
        names.extend(self.bundle.post_tool_hooks.iter().map(|h| h.name().to_string()));
        names
    }

    fn route_kinds(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.bundle.admin_routes.is_some() {
            out.push("admin".to_string());
        }
        if self.bundle.hook_routes.is_some() {
            out.push("hooks".to_string());
        }
        out
    }
}

#[derive(Default)]
struct AttachedServices {
    cases: Option<Arc<dyn CaseServicePort>>,
    proactive: Option<Arc<dyn ProactiveSender>>,
    history: Option<Arc<dyn ChatHistoryReader>>,
    self_url: Option<String>,
}

/// Core plugin lifecycle host: loads/unloads bundled Rust and dynamic plugins.
pub struct PluginHost {
    builtins: RwLock<HashMap<String, Arc<dyn AgentPlugin>>>,
    sources: RwLock<BTreeMap<String, PluginSource>>,
    loaded: RwLock<BTreeMap<String, LoadedPlugin>>,
    version: AtomicU64,
    env: BTreeMap<String, String>,
    db: PgPool,
    tenant_id: String,
    agent_name: String,
    secret_key_hex: String,
    data_root: PathBuf,
    models: Arc<dyn ModelRouter>,
    channels: Arc<dyn ChannelHost>,
    services: Arc<ServiceHub>,
    migrator: Option<Arc<dyn PluginDbMigrator>>,
    attached: RwLock<AttachedServices>,
}

impl PluginHost {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        db: PgPool,
        tenant_id: impl Into<String>,
        agent_name: impl Into<String>,
        secret_key_hex: impl Into<String>,
        data_root: impl Into<PathBuf>,
        env: BTreeMap<String, String>,
        models: Arc<dyn ModelRouter>,
        channels: Arc<dyn ChannelHost>,
        services: Arc<ServiceHub>,
        migrator: Option<Arc<dyn PluginDbMigrator>>,
    ) -> Self {
        Self {
            builtins: RwLock::new(HashMap::new()),
            sources: RwLock::new(BTreeMap::new()),
            loaded: RwLock::new(BTreeMap::new()),
            version: AtomicU64::new(0),
            env,
            db,
            tenant_id: tenant_id.into(),
            agent_name: agent_name.into(),
            secret_key_hex: secret_key_hex.into(),
            data_root: data_root.into(),
            models,
            channels,
            services,
            migrator,
            attached: RwLock::new(AttachedServices::default()),
        }
    }

    pub fn register_builtin(&self, plugin: Arc<dyn AgentPlugin>) {
        if let Ok(mut guard) = self.builtins.write() {
            guard.insert(plugin.name().to_string(), plugin);
        }
    }

    pub fn with_builtins(self, plugins: impl IntoIterator<Item = Arc<dyn AgentPlugin>>) -> Self {
        for p in plugins {
            self.register_builtin(p);
        }
        self
    }

    pub fn has_builtin(&self, name: &str) -> bool {
        self.builtins
            .read()
            .ok()
            .is_some_and(|g| g.contains_key(name))
    }

    pub fn services(&self) -> Arc<ServiceHub> {
        Arc::clone(&self.services)
    }

    pub fn use_cases(&self, cases: Arc<dyn CaseServicePort>) {
        if let Ok(mut g) = self.attached.write() {
            g.cases = Some(cases);
        }
    }

    pub fn use_proactive(&self, proactive: Arc<dyn ProactiveSender>) {
        if let Ok(mut g) = self.attached.write() {
            g.proactive = Some(proactive);
        }
    }

    pub fn use_history(&self, history: Arc<dyn ChatHistoryReader>) {
        if let Ok(mut g) = self.attached.write() {
            g.history = Some(history);
        }
    }

    pub fn set_self_url(&self, url: impl Into<String>) {
        if let Ok(mut g) = self.attached.write() {
            g.self_url = Some(url.into());
        }
    }

    pub fn set_sources(&self, sources: BTreeMap<String, PluginSource>) {
        if let Ok(mut g) = self.sources.write() {
            *g = sources;
        }
    }

    pub fn sources(&self) -> BTreeMap<String, PluginSource> {
        self.sources
            .read()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn source(&self, name: &str) -> Option<PluginSource> {
        self.sources.read().ok().and_then(|g| g.get(name).cloned())
    }

    pub fn enabled(&self) -> Vec<String> {
        self.loaded
            .read()
            .ok()
            .map(|g| g.keys().cloned().collect())
            .unwrap_or_default()
    }

    pub fn is_enabled(&self, name: &str) -> bool {
        self.loaded
            .read()
            .ok()
            .is_some_and(|g| g.contains_key(name))
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    pub fn storage_for(&self, plugin: &str) -> PostgresPluginRecords {
        PostgresPluginRecords::new(
            self.db.clone(),
            self.tenant_id.clone(),
            self.agent_name.clone(),
            plugin.to_string(),
        )
    }

    /// Loads and enables a plugin with `config`, applying SQL migrations and registering channels.
    /// On any error nothing registered stays enabled.
    pub async fn enable(&self, name: &str, config: Map<String, Value>) -> Result<(), PluginError> {
        if self.is_enabled(name) {
            return Ok(());
        }

        let source = self.source(name).ok_or_else(|| {
            let known: Vec<String> = self.sources().keys().cloned().collect();
            let list = if known.is_empty() {
                "none".to_string()
            } else {
                known.join(", ")
            };
            PluginError::not_found(name, format!("not found (known: {list})"))
        })?;

        let manifest = &source.manifest;
        let missing_env: Vec<&str> = manifest
            .requires_env
            .iter()
            .filter(|k| self.env.get(k.as_str()).is_none_or(|v| v.is_empty()))
            .map(String::as_str)
            .collect();
        if !missing_env.is_empty() {
            return Err(PluginError::config(
                name,
                format!("set the environment variable(s) {}", missing_env.join(", ")),
            ));
        }

        let mut merged = manifest.defaults();
        for (k, v) in config {
            merged.insert(k, v);
        }
        let missing_cfg: Vec<&str> = manifest
            .user_config
            .iter()
            .filter(|(k, spec)| spec.required && !merged.contains_key(k.as_str()))
            .map(|(k, _)| k.as_str())
            .collect();
        if !missing_cfg.is_empty() {
            return Err(PluginError::config(
                name,
                format!("missing setting(s): {}", missing_cfg.join(", ")),
            ));
        }

        // Resolve runtime BEFORE running migrations so unsupported plugins fail fast and cleanly.
        let runtime = resolve_runtime(&source, self.has_builtin(name))?;

        // Run SQL migrations if declared and a migrator is configured.
        if let (Some(ref mig_spec), Some(ref migrator)) = (&manifest.migrations, &self.migrator) {
            let mig_dir = source.folder.join(&mig_spec.dir);
            let sql_files = load_migration_files_from_dir(name, &mig_dir, &mig_spec.prefix)
                .map_err(|err| PluginError::load(name, format!("migration error: {err}")))?;
            migrator
                .apply_plugin_migrations(name, &mig_spec.prefix, &sql_files)
                .await
                .map_err(|err| PluginError::load(name, format!("migration failed: {err}")))?;
        }

        let data_dir = self.data_root.join("plugins").join(name);
        if let Err(err) = fs::create_dir_all(&data_dir) {
            return Err(PluginError::load(
                name,
                format!("cannot create plugin data dir {}: {err}", data_dir.display()),
            ));
        }

        let mut env_secrets = BTreeMap::new();
        for env_key in &manifest.requires_env {
            if let Some(val) = self.env.get(env_key) {
                env_secrets.insert(env_key.clone(), val.clone());
            }
        }

        let (cases, proactive, history, self_url) = self
            .attached
            .read()
            .map(|g| {
                (
                    g.cases.clone(),
                    g.proactive.clone(),
                    g.history.clone(),
                    g.self_url.clone(),
                )
            })
            .unwrap_or((None, None, None, None));

        // Khóa `role` chung cho mọi plugin (H1); đọc trước khi `merged` chuyển vào ctx.
        let role_cfg = merged.get("role").cloned();
        let ctx = PluginContext {
            plugin_name: name.to_string(),
            tenant_id: self.tenant_id.clone(),
            agent_name: self.agent_name.clone(),
            db: self.db.clone(),
            storage: Arc::new(self.storage_for(name)),
            secret_key_hex: self.secret_key_hex.clone(),
            data_dir,
            config: merged,
            env_secrets,
            models: Arc::clone(&self.models),
            cases,
            proactive,
            history,
            channels: Arc::clone(&self.channels),
            services: Arc::clone(&self.services),
            self_url,
        };

        let (mut bundle, exec_client) = match runtime {
            ResolvedRuntime::Builtin => {
                let builtin = self
                    .builtins
                    .read()
                    .ok()
                    .and_then(|g| g.get(name).cloned())
                    .ok_or_else(|| {
                        PluginError::load(name, "builtin Rust plugin not found in registry")
                    })?;
                let bundle = builtin
                    .register(ctx)
                    .await
                    .map_err(|err| PluginError::load(name, format!("failed to load: {err}")))?;
                (bundle, None)
            }
            ResolvedRuntime::Declarative => {
                let decl = DeclarativePlugin::from_source(source.clone());
                let bundle = decl
                    .register(ctx)
                    .await
                    .map_err(|err| PluginError::load(name, format!("failed to load: {err}")))?;
                (bundle, None)
            }
            ResolvedRuntime::Exec => {
                let (bundle, client) = load_exec_plugin(&source, ctx)
                    .await
                    .map_err(|err| PluginError::load(name, format!("failed to load: {err}")))?;
                (bundle, Some(client))
            }
        };

        let overridden = match bundle.role.as_mut() {
            Some(role) => role
                .apply_overrides(name, role_cfg.as_ref())
                .map_err(|err| PluginError::config(name, err.to_string())),
            None => Ok(()),
        };

        // Validate candidate bundle internally and against already loaded plugins.
        if let Err(err) = overridden.and_then(|()| self.validate_candidate(name, &bundle)) {
            if let Some(client) = exec_client {
                client.shutdown().await;
            }
            return Err(err);
        }

        // Register channels with ChannelHost (roll back on failure).
        let mut registered_channels: Vec<String> = Vec::new();
        for adapter in &bundle.channels {
            let ch_name = adapter.name().to_string();
            if let Err(err) = self
                .channels
                .register_channel(name, Arc::clone(adapter))
                .await
            {
                for prev in registered_channels.into_iter().rev() {
                    let _ = self.channels.unregister_channel(name, &prev).await;
                }
                if let Some(client) = exec_client {
                    client.shutdown().await;
                }
                return Err(PluginError::load(
                    name,
                    format!("failed registering channel {ch_name}: {err}"),
                ));
            }
            registered_channels.push(ch_name);
        }

        if let Ok(mut guard) = self.loaded.write() {
            guard.insert(
                name.to_string(),
                LoadedPlugin {
                    source,
                    runtime,
                    bundle,
                    exec_client,
                },
            );
        }
        self.bump();
        Ok(())
    }

    /// Disables a loaded plugin, unregistering its channels and terminating any exec subprocess.
    pub async fn disable(&self, name: &str) {
        let removed = self
            .loaded
            .write()
            .ok()
            .and_then(|mut g| g.remove(name));
        let Some(loaded) = removed else {
            return;
        };

        for ch in loaded.bundle.channels.iter().rev() {
            if let Err(err) = self.channels.unregister_channel(name, ch.name()).await {
                warn!(plugin = name, channel = ch.name(), error = %err, "failed unregistering plugin channel");
            }
        }
        if let Some(client) = loaded.exec_client {
            client.shutdown().await;
        }
        self.bump();
    }

    /// Disables every loaded plugin in reverse order.
    pub async fn close(&self) {
        let mut names = self.enabled();
        names.reverse();
        for name in names {
            self.disable(&name).await;
        }
    }

    /// Returns a snapshot of all contributions from currently enabled plugins.
    pub fn contributions(&self) -> Contributions {
        let Ok(guard) = self.loaded.read() else {
            return Contributions::default();
        };
        let mut out = Contributions::default();
        for (plugin_name, loaded) in guard.iter() {
            out.tools.extend(loaded.bundle.tools.iter().cloned());
            out.session_sections
                .extend(loaded.bundle.session_sections.iter().cloned());
            out.turn_sections
                .extend(loaded.bundle.turn_sections.iter().cloned());
            out.step_sections
                .extend(loaded.bundle.step_sections.iter().cloned());
            out.pre_model_hooks
                .extend(loaded.bundle.pre_model_hooks.iter().cloned());
            out.post_model_hooks
                .extend(loaded.bundle.post_model_hooks.iter().cloned());
            out.pre_tool_hooks
                .extend(loaded.bundle.pre_tool_hooks.iter().cloned());
            out.post_tool_hooks
                .extend(loaded.bundle.post_tool_hooks.iter().cloned());
            out.authenticators
                .extend(loaded.bundle.authenticators.iter().cloned());
            out.observers
                .extend(loaded.bundle.observers.iter().cloned());
            out.channels.extend(loaded.bundle.channels.iter().cloned());
            if out.turn_graph.is_none() {
                if let Some(ref tg) = loaded.bundle.turn_graph {
                    out.turn_graph = Some(Arc::clone(tg));
                }
            }
            for case_spec in &loaded.bundle.cases {
                out.cases
                    .push((plugin_name.clone(), Arc::clone(case_spec)));
            }
            out.jobs
                .extend(loaded.bundle.background_jobs.iter().cloned());
            if let Some(ref role) = loaded.bundle.role {
                out.roles.push(RoleEntry {
                    plugin: plugin_name.clone(),
                    spec: role.clone(),
                });
            }
        }
        out
    }

    /// (plugin nhân sự, plugin nó `requires` mà chưa bật), từ manifest của plugin đang bật có `role`.
    pub fn missing_requires(&self) -> Vec<(String, String)> {
        let Ok(guard) = self.loaded.read() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (plugin_name, loaded) in guard.iter() {
            if loaded.bundle.role.is_none() {
                continue;
            }
            for req in &loaded.source.manifest.requires {
                if !guard.contains_key(req) {
                    out.push((plugin_name.clone(), req.clone()));
                }
            }
        }
        out
    }

    /// Returns a `kind -> (plugin, Arc<CaseSpec>)` map for wiring directly into [`crate::CaseEngine`].
    pub fn case_specs(&self) -> HashMap<String, (String, Arc<CaseSpec>)> {
        let mut out = HashMap::new();
        for (plugin, spec) in self.contributions().cases {
            out.insert(spec.kind.clone(), (plugin, spec));
        }
        out
    }

    /// Delivers an observed message to every enabled plugin observer with a 10s timeout per observer.
    /// Never fails or propagates observer errors.
    pub async fn observe(&self, message: &ObservedMessage) {
        let observers = self.contributions().observers;
        let timeout = Duration::from_secs_f64(OBSERVER_TIMEOUT_S);
        for observer in observers {
            match tokio::time::timeout(timeout, observer.observe(message)).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    warn!(channel = %message.channel, error = %err, "message observer failed");
                }
                Err(_) => {
                    warn!(channel = %message.channel, "message observer timed out");
                }
            }
        }
    }

    /// Returns the `admin_routes` or `hook_routes` Axum [`Router`] for an enabled plugin.
    pub fn routes(&self, plugin: &str, kind: RouteKind) -> Option<Router> {
        let guard = self.loaded.read().ok()?;
        let loaded = guard.get(plugin)?;
        match kind {
            RouteKind::Admin => loaded.bundle.admin_routes.clone(),
            RouteKind::Hooks => loaded.bundle.hook_routes.clone(),
        }
    }

    pub fn admin_router(&self, plugin: &str) -> Option<Router> {
        self.routes(plugin, RouteKind::Admin)
    }

    pub fn hook_router(&self, plugin: &str) -> Option<Router> {
        self.routes(plugin, RouteKind::Hooks)
    }

    /// Builds a snapshot Axum [`Router`] nesting every enabled plugin's routes of `kind` under
    /// `/{plugin}`.
    pub fn combined_router(&self, kind: RouteKind) -> Router {
        let mut router = Router::new();
        if let Ok(guard) = self.loaded.read() {
            for (name, loaded) in guard.iter() {
                let sub = match kind {
                    RouteKind::Admin => loaded.bundle.admin_routes.clone(),
                    RouteKind::Hooks => loaded.bundle.hook_routes.clone(),
                };
                if let Some(sub_router) = sub {
                    router = router.nest(&format!("/{name}"), sub_router);
                }
            }
        }
        router
    }

    /// Returns `(ui_folder, UiSpec)` for an enabled plugin with UI assets.
    pub fn ui(&self, plugin: &str) -> Option<(PathBuf, UiSpec)> {
        let guard = self.loaded.read().ok()?;
        let loaded = guard.get(plugin)?;
        let spec = loaded.source.manifest.ui.as_ref()?;
        Some((loaded.source.folder.join(&spec.dir), spec.clone()))
    }

    /// Returns the name of the enabled plugin whose UI `home = true` (the dashboard).
    pub fn home(&self) -> Option<String> {
        let guard = self.loaded.read().ok()?;
        guard.iter().find_map(|(name, loaded)| {
            loaded
                .source
                .manifest
                .ui
                .as_ref()
                .filter(|u| u.home)
                .map(|_| name.clone())
        })
    }

    /// Returns the configured max request body limit in KiB for `plugin`'s admin routes.
    pub fn max_body_kb(&self, plugin: &str) -> usize {
        self.source(plugin)
            .map(|s| s.manifest.max_body_kb)
            .unwrap_or(DEFAULT_MAX_BODY_KB)
    }

    /// Returns status rows for every discovered plugin, sorted by name.
    pub fn status(&self) -> Vec<PluginStatus> {
        let sources = self.sources();
        let Ok(loaded_map) = self.loaded.read() else {
            return Vec::new();
        };

        sources
            .into_iter()
            .map(|(name, source)| {
                let loaded = loaded_map.get(&name);
                let runtime_label = loaded
                    .map(|l| match l.runtime {
                        ResolvedRuntime::Builtin => "builtin",
                        ResolvedRuntime::Declarative => "declarative",
                        ResolvedRuntime::Exec => "exec",
                    })
                    .unwrap_or_else(|| {
                        if let Some(rt) = source.manifest.runtime {
                            rt.as_str()
                        } else if self.has_builtin(&name) {
                            "builtin"
                        } else if source.manifest.exec.is_some() {
                            "exec"
                        } else if source.has_unsupported_entry()
                            && source.manifest.tools.is_empty()
                            && source.manifest.sections.is_empty()
                        {
                            "unsupported-runtime"
                        } else {
                            "declarative"
                        }
                    });

                PluginStatus {
                    name: name.clone(),
                    version: source.manifest.version.clone(),
                    origin: source.origin.as_str().to_string(),
                    folder: source.folder.to_string_lossy().into_owned(),
                    description: source.manifest.description.clone(),
                    runtime: runtime_label.to_string(),
                    enabled: loaded.is_some(),
                    tools: loaded
                        .map(|l| {
                            l.bundle
                                .tools
                                .iter()
                                .map(|t| t.spec().name.clone())
                                .collect()
                        })
                        .unwrap_or_default(),
                    sections: loaded.map(LoadedPlugin::section_names).unwrap_or_default(),
                    hooks: loaded.map(LoadedPlugin::hook_names).unwrap_or_default(),
                    channels: loaded
                        .map(|l| {
                            l.bundle
                                .channels
                                .iter()
                                .map(|c| c.name().to_string())
                                .collect()
                        })
                        .unwrap_or_default(),
                    jobs: loaded
                        .map(|l| {
                            l.bundle
                                .background_jobs
                                .iter()
                                .map(|j| j.name.clone())
                                .collect()
                        })
                        .unwrap_or_default(),
                    routes: loaded.map(LoadedPlugin::route_kinds).unwrap_or_default(),
                }
            })
            .collect()
    }

    fn validate_candidate(&self, name: &str, bundle: &PluginBundle) -> Result<(), PluginError> {
        // 1. Validate internal invariants: channels, cases, turn_graph, jobs.
        let mut my_tools = BTreeSet::new();
        for t in &bundle.tools {
            let tn = t.spec().name.clone();
            if !my_tools.insert(tn.clone()) {
                return Err(PluginError::conflict(
                    name,
                    format!("tool {tn} registered twice"),
                ));
            }
        }

        let mut my_sections = BTreeSet::new();
        for s in &bundle.session_sections {
            my_sections.insert(s.name().to_string());
        }
        for s in &bundle.turn_sections {
            my_sections.insert(s.name().to_string());
        }
        for s in &bundle.step_sections {
            my_sections.insert(s.name().to_string());
        }

        let mut my_channels = BTreeSet::new();
        for ch in &bundle.channels {
            let ch_name = ch.name();
            if !valid_channel_name(ch_name)
                || RESERVED_CHANNELS.contains(&ch_name)
                || ch_name.starts_with("http-")
            {
                return Err(PluginError::load(
                    name,
                    format!("invalid channel name {ch_name:?}"),
                ));
            }
            if !my_channels.insert(ch_name.to_string()) {
                return Err(PluginError::conflict(
                    name,
                    format!("channel {ch_name} registered twice"),
                ));
            }
            if let Some(owner) = self.channels.channel_plugin(ch_name) {
                if owner != name {
                    return Err(PluginError::conflict(
                        name,
                        format!("channel {ch_name} already comes from {owner}"),
                    ));
                }
            }
        }

        let mut my_jobs = BTreeSet::new();
        for job in &bundle.background_jobs {
            if !valid_channel_name(&job.name) {
                return Err(PluginError::load(
                    name,
                    format!("invalid job name {:?}", job.name),
                ));
            }
            if !my_jobs.insert(job.name.clone()) {
                return Err(PluginError::conflict(
                    name,
                    format!("job {} registered twice", job.name),
                ));
            }
        }

        let mut my_cases = BTreeSet::new();
        for spec in &bundle.cases {
            check_case_spec(spec).map_err(|err| PluginError::load(name, err.to_string()))?;
            if !my_cases.insert(spec.kind.clone()) {
                return Err(PluginError::conflict(
                    name,
                    format!("case {} registered twice", spec.kind),
                ));
            }
        }

        if let Some(ref tg) = bundle.turn_graph {
            check_turn_graph_spec(tg).map_err(|err| PluginError::load(name, err.to_string()))?;
        }

        if let Some(ref role) = bundle.role {
            role.check_shape(name)
                .map_err(|err| PluginError::load(name, err.to_string()))?;
        }

        // 2. Check uniqueness against all currently loaded plugins.
        let Ok(loaded_map) = self.loaded.read() else {
            return Ok(());
        };
        for (other_name, other) in loaded_map.iter() {
            if bundle.turn_graph.is_some() && other.bundle.turn_graph.is_some() {
                return Err(PluginError::conflict(
                    name,
                    format!(
                        "an agent walks one turn graph; {other_name} already declares one"
                    ),
                ));
            }

            let other_tools: BTreeSet<String> = other
                .bundle
                .tools
                .iter()
                .map(|t| t.spec().name.clone())
                .collect();
            check_clash(name, other_name, "tool", &my_tools, &other_tools)?;

            let other_sections: BTreeSet<String> = other.section_names().into_iter().collect();
            check_clash(
                name,
                other_name,
                "prompt section",
                &my_sections,
                &other_sections,
            )?;

            let other_channels: BTreeSet<String> = other
                .bundle
                .channels
                .iter()
                .map(|c| c.name().to_string())
                .collect();
            check_clash(name, other_name, "channel", &my_channels, &other_channels)?;

            let other_cases: BTreeSet<String> = other
                .bundle
                .cases
                .iter()
                .map(|c| c.kind.clone())
                .collect();
            check_clash(name, other_name, "case", &my_cases, &other_cases)?;
        }

        Ok(())
    }

    fn bump(&self) {
        self.version.fetch_add(1, Ordering::Release);
    }
}

fn check_clash(
    candidate: &str,
    other: &str,
    kind: &str,
    mine: &BTreeSet<String>,
    theirs: &BTreeSet<String>,
) -> Result<(), PluginError> {
    let clash: Vec<&str> = mine.intersection(theirs).map(String::as_str).collect();
    if !clash.is_empty() {
        return Err(PluginError::conflict(
            candidate,
            format!("{kind} {} already comes from {other}", clash.join(", ")),
        ));
    }
    Ok(())
}

// ============================================================================
// Background Job Manager
// ============================================================================

#[derive(Debug, Clone)]
pub struct JobSettings {
    pub tick_s: f64,
    pub restart_s: Vec<f64>,
    pub stable_s: f64,
    pub stop_grace_s: f64,
}

impl Default for JobSettings {
    fn default() -> Self {
        Self {
            tick_s: 2.0,
            restart_s: vec![1.0, 5.0, 30.0, 120.0],
            stable_s: 60.0,
            stop_grace_s: 5.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobStatus {
    pub name: String,
    pub running: bool,
    pub error: Option<String>,
}

struct RunningJob {
    runner_ptr: usize,
    handle: JoinHandle<()>,
    started_at: Instant,
}

#[derive(Default)]
struct JobSupervisorState {
    runs: HashMap<String, RunningJob>,
    wanted_keys: BTreeSet<String>,
    failures: HashMap<String, usize>,
    errors: HashMap<String, String>,
    retry_at: HashMap<String, Instant>,
}

/// Supervises [`PluginBackgroundJob`] tasks: spawns jobs for enabled plugins, restarts ended/failed
/// jobs with exponential backoff, and aborts jobs when their plugin is disabled.
pub struct JobManager {
    pub settings: JobSettings,
    state: Mutex<JobSupervisorState>,
}

impl JobManager {
    pub fn new(settings: Option<JobSettings>) -> Self {
        Self {
            settings: settings.unwrap_or_default(),
            state: Mutex::new(JobSupervisorState::default()),
        }
    }

    pub fn job_key(job: &PluginBackgroundJob) -> String {
        format!("{}/{}", job.plugin, job.name)
    }

    /// Reconciles currently running Tokio tasks against `wanted`.
    pub async fn sync(&self, wanted: &[PluginBackgroundJob]) {
        let mut st = self.state.lock().await;
        let now = Instant::now();

        let mut wanted_map: HashMap<String, &PluginBackgroundJob> =
            HashMap::with_capacity(wanted.len());
        for job in wanted {
            wanted_map.insert(Self::job_key(job), job);
        }
        st.wanted_keys = wanted_map.keys().cloned().collect();

        // Stop removed or replaced jobs, and detect finished tasks.
        let existing_keys: Vec<String> = st.runs.keys().cloned().collect();
        for key in existing_keys {
            let wanted_ptr = wanted_map
                .get(&key)
                .map(|j| Arc::as_ptr(&j.runner) as *const () as usize);
            let action = match st.runs.get(&key) {
                Some(run) if wanted_ptr != Some(run.runner_ptr) => 1, // abort
                Some(run) if run.handle.is_finished() => 2,            // ended
                _ => 0,
            };

            if action == 1 {
                if let Some(run) = st.runs.remove(&key) {
                    run.handle.abort();
                    info!(job = %key, "plugin job stopped");
                }
            } else if action == 2 {
                if let Some(run) = st.runs.remove(&key) {
                    let elapsed = now.saturating_duration_since(run.started_at);
                    let short = elapsed.as_secs_f64() < self.settings.stable_s;
                    let fails = if short {
                        st.failures.get(&key).copied().unwrap_or(0) + 1
                    } else {
                        1
                    };
                    st.failures.insert(key.clone(), fails);
                    let pause_s = if self.settings.restart_s.is_empty() {
                        5.0
                    } else {
                        let idx = fails.saturating_sub(1).min(self.settings.restart_s.len() - 1);
                        self.settings.restart_s[idx]
                    };
                    st.retry_at
                        .insert(key.clone(), now + Duration::from_secs_f64(pause_s.max(0.1)));

                    match run.handle.await {
                        Ok(()) => {
                            st.errors.insert(key.clone(), "the job ended".to_string());
                            warn!(job = %key, "plugin job ended; scheduling restart");
                        }
                        Err(join_err) => {
                            let msg: String = format!("task failed: {join_err}")
                                .chars()
                                .take(MAX_JOB_ERROR_CHARS)
                                .collect();
                            st.errors.insert(key.clone(), msg);
                            warn!(job = %key, "plugin job panicked; scheduling restart");
                        }
                    }
                }
            }
        }

        // Prune retry metadata for jobs no longer wanted.
        let stale_retry: Vec<String> = st
            .retry_at
            .keys()
            .filter(|k| !wanted_map.contains_key(*k))
            .cloned()
            .collect();
        for key in stale_retry {
            st.failures.remove(&key);
            st.errors.remove(&key);
            st.retry_at.remove(&key);
        }

        // Spawn missing jobs that are not in backoff cooldown.
        for (key, job) in wanted_map {
            if st.runs.contains_key(&key) {
                continue;
            }
            if let Some(retry_until) = st.retry_at.get(&key) {
                if now < *retry_until {
                    continue;
                }
            }
            let runner = Arc::clone(&job.runner);
            let runner_ptr = Arc::as_ptr(&runner) as *const () as usize;
            let handle = tokio::spawn(async move {
                runner.run().await;
            });
            st.runs.insert(
                key.clone(),
                RunningJob {
                    runner_ptr,
                    handle,
                    started_at: now,
                },
            );
            info!(job = %key, "plugin job started");
        }
    }

    /// Returns the status list for `GET /v1/admin/jobs`.
    pub async fn list_jobs(&self) -> Vec<JobStatus> {
        let st = self.state.lock().await;
        let mut names: BTreeSet<String> = st.wanted_keys.clone();
        for k in st.runs.keys() {
            names.insert(k.clone());
        }
        names
            .into_iter()
            .map(|name| {
                let running = st
                    .runs
                    .get(&name)
                    .is_some_and(|r| !r.handle.is_finished());
                JobStatus {
                    error: st.errors.get(&name).cloned(),
                    name,
                    running,
                }
            })
            .collect()
    }

    /// Aborts all running background jobs cleanly.
    pub async fn close(&self) {
        let mut st = self.state.lock().await;
        let runs: Vec<(String, RunningJob)> = st.runs.drain().collect();
        for (key, run) in runs {
            run.handle.abort();
            info!(job = %key, "plugin job stopped");
        }
    }
}
