//! Runtime plugin manager (`plugins/manager.py` port): reconciles PostgreSQL plugin state
//! (`PostgresPluginStateStore`) against discovered bundled & `/data/installed` plugins, seals
//! sensitive `[[config]]` / `[user_config]` values with `secret_cipher`, supervises background
//! jobs (`list_jobs`), and dispatches `/v1/plugins/:plugin/*` and `/v1/hooks/:plugin/*`.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_proto::valid_channel_name;
use axum::extract::{OriginalUri, Request};
use axum::http::uri::PathAndQuery;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use runtime_store::{PluginState, PostgresPluginStateStore, Profile};
use secret_cipher::{decrypt_with, encrypt_with, mask_secret};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::host::{Contributions, JobManager, JobStatus, PluginHost, RouteKind};
use crate::installer::{PluginInstaller, Staged};
use crate::manifest::{
    discover, ConfigField, ConfigFieldType, Discovery, PluginError, PluginOrigin, PluginSource,
};

pub const REFRESH_S: f64 = 5.0;
pub const MAX_STRING_SETTING: usize = 4000;
pub const MAX_ERROR_CHARS: usize = 4000;
pub const NO_SECRET_KEY_MSG: &str =
    "no secret encryption key is configured (set AGENT_SECRET_ENCRYPTION_KEY or service home secret.key)";

pub type PluginRootsFn = Arc<dyn Fn() -> Vec<(PluginOrigin, PathBuf)> + Send + Sync>;
pub type OnChangeFn = Arc<dyn Fn() + Send + Sync>;

struct ManagerState {
    checked_at: Option<Instant>,
    seen: Option<String>,
    broken: BTreeMap<String, String>,
    applied: HashMap<String, String>,
}

/// Manages plugin discovery, database state reconciliation, secret config encryption/masking,
/// installation/uninstallation, background job supervision, and dynamic route lookup.
pub struct PluginManager {
    host: Arc<PluginHost>,
    store: PostgresPluginStateStore,
    profile: Profile,
    roots: PluginRootsFn,
    tenant_id: String,
    secret_key: Option<String>,
    installer: Option<PluginInstaller>,
    jobs: Arc<JobManager>,
    refresh_interval: Duration,
    state: Mutex<ManagerState>,
    on_change: Option<OnChangeFn>,
}

impl PluginManager {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        host: Arc<PluginHost>,
        store: PostgresPluginStateStore,
        profile: Profile,
        roots: PluginRootsFn,
        tenant_id: impl Into<String>,
        secret_key: Option<String>,
        installer: Option<PluginInstaller>,
        jobs: Option<Arc<JobManager>>,
    ) -> Self {
        let initial_applied: HashMap<String, String> = host
            .enabled()
            .into_iter()
            .map(|name| (name, state_fingerprint(None)))
            .collect();

        Self {
            host,
            store,
            profile,
            roots,
            tenant_id: tenant_id.into(),
            secret_key: secret_key.filter(|k| !k.trim().is_empty()),
            installer,
            jobs: jobs.unwrap_or_else(|| Arc::new(JobManager::new(None))),
            refresh_interval: Duration::from_secs_f64(REFRESH_S),
            state: Mutex::new(ManagerState {
                checked_at: None,
                seen: None,
                broken: BTreeMap::new(),
                applied: initial_applied,
            }),
            on_change: None,
        }
    }

    pub fn with_refresh_interval(mut self, interval: Duration) -> Self {
        self.refresh_interval = interval;
        self
    }

    pub fn with_on_change(mut self, callback: OnChangeFn) -> Self {
        self.on_change = Some(callback);
        self
    }

    pub fn can_install(&self) -> bool {
        self.installer.is_some()
    }

    pub fn host(&self) -> &Arc<PluginHost> {
        &self.host
    }

    pub fn jobs(&self) -> &Arc<JobManager> {
        &self.jobs
    }

    pub fn contributions(&self) -> Contributions {
        self.host.contributions()
    }

    /// Performs the initial discovery, DB reconciliation, and background job startup.
    pub async fn start(&self) -> anyhow::Result<()> {
        self.refresh(true).await?;
        Ok(())
    }

    /// Reconciles enabled plugins with `PostgresPluginStateStore` (throttled by `refresh_interval`
    /// unless `force` is true) and syncs background jobs.
    pub async fn refresh(&self, force: bool) -> anyhow::Result<bool> {
        let mut st = self.state.lock().await;
        if !force {
            if let Some(checked) = st.checked_at {
                if checked.elapsed() < self.refresh_interval {
                    return Ok(false);
                }
            }
        }

        let seen = self.store.fingerprint(&self.tenant_id).await?;
        let mut changed = false;
        if force || st.seen.as_deref() != Some(seen.as_str()) {
            let before_ver = self.host.version();
            self.reconcile_locked(&mut st).await?;
            st.seen = Some(self.store.fingerprint(&self.tenant_id).await?);
            changed = self.host.version() != before_ver;
        }
        st.checked_at = Some(Instant::now());
        drop(st);

        self.sync_jobs().await;
        if changed {
            self.notify_change();
        }
        Ok(changed)
    }

    /// Syncs background jobs with the currently enabled plugins' contributions.
    pub async fn sync_jobs(&self) {
        let wanted = self.host.contributions().jobs;
        self.jobs.sync(&wanted).await;
    }

    /// Runs the background job supervisor loop indefinitely until aborted.
    pub async fn run_jobs_loop(&self) {
        let tick = Duration::from_secs_f64(self.jobs.settings.tick_s.max(0.2));
        loop {
            self.sync_jobs().await;
            tokio::time::sleep(tick).await;
        }
    }

    /// Returns job status rows for `GET /v1/admin/jobs`.
    pub async fn list_jobs(&self) -> Vec<JobStatus> {
        self.jobs.list_jobs().await
    }

    /// Shuts down all background jobs and disables all loaded plugins.
    pub async fn close(&self) {
        self.jobs.close().await;
        self.host.close().await;
    }

    // ========================================================================
    // Admin reading & management APIs
    // ========================================================================

    pub async fn list(&self) -> Result<Value, PluginError> {
        let rows: HashMap<String, PluginState> = self
            .store
            .list(&self.tenant_id)
            .await
            .map_err(|err| PluginError::runtime("plugins", err.to_string()))?
            .into_iter()
            .map(|r| (r.name.clone(), r))
            .collect();

        let sources = self.host.sources();
        let broken = self.state.lock().await.broken.clone();

        let plugins: Vec<Value> = sources
            .iter()
            .map(|(name, source)| self.describe(source, rows.get(name)))
            .collect();

        Ok(json!({
            "plugins": plugins,
            "broken": broken,
            "can_install": self.can_install(),
        }))
    }

    pub async fn show(&self, name: &str) -> Result<Value, PluginError> {
        let st = self.state.lock().await;
        let source = self.source_locked(name, &st)?;
        drop(st);
        let row = self
            .store
            .get(&self.tenant_id, name)
            .await
            .map_err(|err| PluginError::runtime(name, err.to_string()))?;
        Ok(self.describe(&source, row.as_ref()))
    }

    pub async fn enable(
        &self,
        name: &str,
        settings: Option<Map<String, Value>>,
    ) -> Result<Value, PluginError> {
        self.change(name, settings.unwrap_or_default(), Some(true))
            .await
    }

    pub async fn disable(&self, name: &str) -> Result<Value, PluginError> {
        self.change(name, Map::new(), Some(false)).await
    }

    pub async fn configure(
        &self,
        name: &str,
        settings: Map<String, Value>,
    ) -> Result<Value, PluginError> {
        self.change(name, settings, None).await
    }

    pub async fn install_folder(
        &self,
        path: PathBuf,
        enable: bool,
    ) -> Result<Value, PluginError> {
        let installer = self.need_installer()?.clone();
        let staged = tokio::task::spawn_blocking(move || installer.stage_folder(&path))
            .await
            .map_err(|err| PluginError::install(format!("install task failed: {err}")))??;
        self.finish_install(staged, enable).await
    }

    pub async fn install_zip(&self, data: Vec<u8>, enable: bool) -> Result<Value, PluginError> {
        let installer = self.need_installer()?.clone();
        let staged = tokio::task::spawn_blocking(move || installer.stage_zip(&data))
            .await
            .map_err(|err| PluginError::install(format!("install task failed: {err}")))??;
        self.finish_install(staged, enable).await
    }

    pub async fn install_git(
        &self,
        url: &str,
        git_ref: Option<&str>,
        enable: bool,
    ) -> Result<Value, PluginError> {
        let installer = self.need_installer()?.clone();
        let staged = installer.stage_git(url, git_ref).await?;
        self.finish_install(staged, enable).await
    }

    pub async fn uninstall(&self, name: &str) -> Result<(), PluginError> {
        let installer = self.need_installer()?.clone();
        let mut st = self.state.lock().await;
        let source = self.source_locked(name, &st)?;
        if source.origin != PluginOrigin::Installed {
            return Err(PluginError::config(
                name,
                format!(
                    "a {} plugin cannot be uninstalled; disable it instead",
                    source.origin.as_str()
                ),
            ));
        }

        self.unload_locked(name, &mut st).await;
        let name_owned = name.to_string();
        tokio::task::spawn_blocking(move || installer.uninstall(&name_owned))
            .await
            .map_err(|err| PluginError::install(format!("uninstall task failed: {err}")))??;

        self.store
            .delete(&self.tenant_id, name)
            .await
            .map_err(|err| PluginError::runtime(name, err.to_string()))?;

        self.rediscover_locked(&mut st)?;
        st.seen = Some(
            self.store
                .fingerprint(&self.tenant_id)
                .await
                .map_err(|err| PluginError::runtime(name, err.to_string()))?,
        );
        drop(st);

        self.sync_jobs().await;
        self.notify_change();
        info!(plugin = name, "plugin uninstalled");
        Ok(())
    }

    // ========================================================================
    // Dynamic route resolution & dispatch for `/v1/plugins/:plugin/*` & `/v1/hooks/:plugin/*`
    // ========================================================================

    /// Refreshes plugin state (best-effort) and returns the live [`Router`] for `plugin` & `kind`.
    pub async fn resolve_route(&self, plugin: &str, kind: RouteKind) -> Option<Router> {
        if !valid_channel_name(plugin) {
            return None;
        }
        if let Err(err) = self.refresh(false).await {
            warn!(plugin = plugin, error = %err, "plugin refresh failed before plugin route");
        }
        self.host.routes(plugin, kind)
    }

    /// Dispatches a request targeting `/v1/plugins/:plugin/*` or `/v1/hooks/:plugin/*` by:
    /// 1. Validating the plugin name and refreshing plugin state.
    /// 2. Looking up the plugin's live `admin_routes` / `hook_routes` router.
    /// 3. Stripping the leading `/{plugin}` path segment while preserving query parameters.
    /// 4. Handing `(router, rewritten_req)` to `invoke` (e.g. `tower::ServiceExt::oneshot`).
    pub async fn dispatch_route_with<F, Fut>(
        &self,
        plugin: &str,
        kind: RouteKind,
        mut req: Request,
        invoke: F,
    ) -> Response
    where
        F: FnOnce(Router, Request) -> Fut,
        Fut: Future<Output = Response>,
    {
        let Some(router) = self.resolve_route(plugin, kind).await else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({
                    "error": {
                        "kind": "not_found",
                        "message": "no such plugin route"
                    }
                })),
            )
                .into_response();
        };
        if req.extensions().get::<OriginalUri>().is_none() {
            let orig = req.uri().clone();
            req.extensions_mut().insert(OriginalUri(orig));
        }
        strip_plugin_prefix(&mut req, plugin);
        invoke(router, req).await
    }

    // ========================================================================
    // Internals
    // ========================================================================

    async fn change(
        &self,
        name: &str,
        settings: Map<String, Value>,
        enabled: Option<bool>,
    ) -> Result<Value, PluginError> {
        let reload = !settings.is_empty();
        let mut st = self.state.lock().await;
        let source = self.source_locked(name, &st)?;
        let existing = self
            .store
            .get(&self.tenant_id, name)
            .await
            .map_err(|err| PluginError::runtime(name, err.to_string()))?;

        let mut row = existing.unwrap_or_else(|| PluginState {
            name: name.to_string(),
            enabled: self.profile.plugins.enabled.iter().any(|n| n == name),
            ..Default::default()
        });

        row = self.with_settings(&source, row, &settings)?;
        if let Some(flag) = enabled {
            row.enabled = flag;
        }
        row.error = None;

        self.store
            .save(&self.tenant_id, &row)
            .await
            .map_err(|err| PluginError::runtime(name, err.to_string()))?;

        let apply_err = self.apply_locked(&source, Some(&row), reload, &mut st).await;
        st.seen = Some(
            self.store
                .fingerprint(&self.tenant_id)
                .await
                .map_err(|err| PluginError::runtime(name, err.to_string()))?,
        );
        let stored = self
            .store
            .get(&self.tenant_id, name)
            .await
            .map_err(|err| PluginError::runtime(name, err.to_string()))?;
        drop(st);

        self.sync_jobs().await;
        self.notify_change();
        info!(
            plugin = name,
            enabled = self.host.is_enabled(name),
            "plugin state updated"
        );

        if let Some(err) = apply_err {
            return Err(err);
        }
        Ok(self.describe(&source, stored.as_ref()))
    }

    async fn finish_install(&self, staged: Staged, enable: bool) -> Result<Value, PluginError> {
        let installer = self.need_installer()?.clone();
        let name = staged.manifest.name.clone();

        if let Some(known) = self.host.source(&name) {
            if known.origin != PluginOrigin::Installed {
                installer.discard(&staged);
                return Err(PluginError::conflict(
                    &name,
                    format!("a {} plugin has this name", known.origin.as_str()),
                ));
            }
        }

        let mut st = self.state.lock().await;
        self.unload_locked(&name, &mut st).await;

        let staged_clone = staged.clone();
        let commit_res = tokio::task::spawn_blocking(move || installer.commit(&staged_clone))
            .await
            .map_err(|err| PluginError::install(format!("commit task failed: {err}")))?;
        if let Err(err) = commit_res {
            return Err(err);
        }

        let mut row = self
            .store
            .get(&self.tenant_id, &name)
            .await
            .map_err(|err| PluginError::runtime(&name, err.to_string()))?
            .unwrap_or_else(|| PluginState {
                name: name.clone(),
                ..Default::default()
            });
        row.enabled = row.enabled || enable;
        row.install = Some(staged.install.clone());
        row.error = None;

        self.store
            .save(&self.tenant_id, &row)
            .await
            .map_err(|err| PluginError::runtime(&name, err.to_string()))?;

        self.rediscover_locked(&mut st)?;
        let source = self.source_locked(&name, &st)?;
        let apply_err = self.apply_locked(&source, Some(&row), true, &mut st).await;
        st.seen = Some(
            self.store
                .fingerprint(&self.tenant_id)
                .await
                .map_err(|err| PluginError::runtime(&name, err.to_string()))?,
        );
        let stored = self
            .store
            .get(&self.tenant_id, &name)
            .await
            .map_err(|err| PluginError::runtime(&name, err.to_string()))?;
        drop(st);

        self.sync_jobs().await;
        self.notify_change();

        let install_kind = staged
            .install
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown");
        info!(
            plugin = %name,
            version = %staged.manifest.version,
            kind = install_kind,
            "plugin installed"
        );

        let mut shown = self.describe(&source, stored.as_ref());
        if let Some(err) = apply_err {
            if let Some(obj) = shown.as_object_mut() {
                obj.insert("error".into(), Value::String(err.to_string()));
            }
        }
        Ok(shown)
    }

    async fn reconcile_locked(&self, st: &mut ManagerState) -> anyhow::Result<()> {
        self.rediscover_locked(st)?;
        let rows: HashMap<String, PluginState> = self
            .store
            .list(&self.tenant_id)
            .await?
            .into_iter()
            .map(|r| (r.name.clone(), r))
            .collect();

        let sources = self.host.sources();
        for loaded_name in self.host.enabled() {
            if !sources.contains_key(&loaded_name) {
                self.unload_locked(&loaded_name, st).await;
            }
        }

        for (name, source) in sources {
            let _ = self
                .apply_locked(&source, rows.get(&name), false, st)
                .await;
        }
        Ok(())
    }

    async fn apply_locked(
        &self,
        source: &PluginSource,
        row: Option<&PluginState>,
        reload: bool,
        st: &mut ManagerState,
    ) -> Option<PluginError> {
        let name = source.name();
        let want = row
            .map(|r| r.enabled)
            .unwrap_or_else(|| self.profile.plugins.enabled.iter().any(|n| n == name));
        let fp = state_fingerprint(row);

        let is_loaded = self.host.is_enabled(name);
        if is_loaded && (!want || reload || st.applied.get(name).map(String::as_str) != Some(&fp)) {
            self.unload_locked(name, st).await;
        }
        if !want || self.host.is_enabled(name) {
            return None;
        }

        let config = match self.merged_config(source, row) {
            Ok(cfg) => cfg,
            Err(err) => {
                self.record_load_failure(name, row, &err).await;
                return Some(err);
            }
        };

        if let Err(err) = self.host.enable(name, config).await {
            self.record_load_failure(name, row, &err).await;
            return Some(err);
        }

        st.applied.insert(name.to_string(), fp);
        None
    }

    async fn record_load_failure(
        &self,
        name: &str,
        row: Option<&PluginState>,
        err: &PluginError,
    ) {
        warn!(plugin = name, error = %err, "plugin switched off after load failure");
        let mut failed = row.cloned().unwrap_or_else(|| PluginState {
            name: name.to_string(),
            ..Default::default()
        });
        failed.enabled = false;
        failed.error = Some(err.to_string().chars().take(MAX_ERROR_CHARS).collect());
        if let Err(save_err) = self.store.save(&self.tenant_id, &failed).await {
            warn!(plugin = name, error = %save_err, "failed saving plugin error state");
        }
    }

    async fn unload_locked(&self, name: &str, st: &mut ManagerState) {
        self.host.disable(name).await;
        st.applied.remove(name);
    }

    fn rediscover_locked(&self, st: &mut ManagerState) -> Result<(), PluginError> {
        let roots = (self.roots)();
        let found: Discovery = discover(&roots)?;
        self.host.set_sources(found.plugins);
        st.broken = found.broken;
        Ok(())
    }

    fn source_locked(&self, name: &str, st: &ManagerState) -> Result<PluginSource, PluginError> {
        if let Some(src) = self.host.source(name) {
            return Ok(src);
        }
        let reason = st
            .broken
            .get(name)
            .cloned()
            .unwrap_or_else(|| "not found".to_string());
        Err(PluginError::not_found(name, reason))
    }

    fn need_installer(&self) -> Result<&PluginInstaller, PluginError> {
        self.installer.as_ref().ok_or_else(|| {
            PluginError::install("this service has no folder for installed plugins (--home)")
        })
    }

    fn merged_config(
        &self,
        source: &PluginSource,
        row: Option<&PluginState>,
    ) -> Result<Map<String, Value>, PluginError> {
        let mut config = self
            .profile
            .plugins
            .config(source.name())
            .map_err(|err| PluginError::config(source.name(), err.to_string()))?;
        if let Some(r) = row {
            for (k, v) in &r.config {
                config.insert(k.clone(), v.clone());
            }
            for (k, v) in self.decrypt_secrets(source.name(), r)? {
                config.insert(k, v);
            }
        }
        Ok(config)
    }

    fn decrypt_secrets(
        &self,
        name: &str,
        row: &PluginState,
    ) -> Result<Map<String, Value>, PluginError> {
        let Some(ref sealed) = row.secrets_enc else {
            return Ok(Map::new());
        };
        let Some(ref key) = self.secret_key else {
            return Err(PluginError::secret_key_missing(
                name,
                format!("its stored secret settings cannot be read: {NO_SECRET_KEY_MSG}"),
            ));
        };
        let plain = decrypt_with(key, sealed).map_err(|_| {
            PluginError::config(
                name,
                "its stored secret settings do not decrypt (was the secret key file replaced?)",
            )
        })?;
        match serde_json::from_str::<Value>(&plain) {
            Ok(Value::Object(map)) => Ok(map),
            _ => Err(PluginError::config(
                name,
                "its stored secret settings are corrupted",
            )),
        }
    }

    fn with_settings(
        &self,
        source: &PluginSource,
        mut row: PluginState,
        changes: &Map<String, Value>,
    ) -> Result<PluginState, PluginError> {
        if changes.is_empty() {
            return Ok(row);
        }
        let fields = &source.manifest.user_config;
        let unknown: Vec<&str> = changes
            .keys()
            .filter(|k| !fields.contains_key(k.as_str()))
            .map(String::as_str)
            .collect();
        if !unknown.is_empty() {
            return Err(PluginError::config(
                source.name(),
                format!("unknown setting(s): {}", unknown.join(", ")),
            ));
        }

        let mut secrets: Option<Map<String, Value>> = None;

        for (key, value) in changes {
            let spec = &fields[key];
            if spec.sensitive {
                if value.as_str() == Some("") {
                    continue;
                }
                if secrets.is_none() {
                    secrets = Some(self.decrypt_secrets(source.name(), &row)?);
                }
                let sec_map = secrets.as_mut().expect("initialized above");
                if value.is_null() {
                    sec_map.remove(key);
                } else {
                    sec_map.insert(
                        key.clone(),
                        check_setting_value(source.name(), key, spec, value)?,
                    );
                }
            } else if value.is_null() {
                row.config.remove(key);
            } else {
                row.config.insert(
                    key.clone(),
                    check_setting_value(source.name(), key, spec, value)?,
                );
            }
        }

        if let Some(sec_map) = secrets {
            if sec_map.is_empty() {
                row.secrets_enc = None;
            } else {
                let Some(ref key) = self.secret_key else {
                    return Err(PluginError::secret_key_missing(
                        source.name(),
                        NO_SECRET_KEY_MSG,
                    ));
                };
                let encoded = serde_json::to_string(&Value::Object(sec_map))
                    .map_err(|err| PluginError::config(source.name(), err.to_string()))?;
                let sealed = encrypt_with(key, &encoded)
                    .map_err(|err| PluginError::config(source.name(), err.to_string()))?;
                row.secrets_enc = Some(sealed);
            }
        }

        Ok(row)
    }

    fn describe(&self, source: &PluginSource, row: Option<&PluginState>) -> Value {
        let manifest = &source.manifest;
        let status = self
            .host
            .status()
            .into_iter()
            .find(|s| s.name == source.name());
        let profile_config = self
            .profile
            .plugins
            .config(source.name())
            .unwrap_or_default();

        let (secrets, secrets_unreadable) = match row {
            Some(r) => match self.decrypt_secrets(source.name(), r) {
                Ok(map) => (map, false),
                Err(_) => (Map::new(), true),
            },
            None => (Map::new(), false),
        };

        let mut settings = Vec::with_capacity(manifest.user_config.len());
        for (key, spec) in &manifest.user_config {
            let (val, origin) = resolve_setting(key, spec, row, &secrets, &profile_config);
            let shown = if spec.sensitive {
                val.as_ref().map(|v| {
                    let s = match v {
                        Value::String(st) => st.clone(),
                        other => other.to_string(),
                    };
                    Value::String(mask_secret(&s))
                })
            } else {
                val
            };
            settings.push(json!({
                "key": key,
                "type": spec.field_type.as_str(),
                "title": spec.title,
                "description": spec.description,
                "required": spec.required,
                "sensitive": spec.sensitive,
                "default": if spec.sensitive { Value::Null } else { spec.default.clone().unwrap_or(Value::Null) },
                "value": shown.unwrap_or(Value::Null),
                "source": origin,
            }));
        }

        let managed_by = if row.is_some() {
            Some("admin")
        } else if self.profile.plugins.enabled.iter().any(|n| n == source.name()) {
            Some("profile")
        } else {
            None
        };

        json!({
            "name": source.name(),
            "version": manifest.version,
            "description": manifest.description,
            "origin": source.origin.as_str(),
            "runtime": status.as_ref().map(|s| s.runtime.as_str()).unwrap_or("declarative"),
            "enabled": status.as_ref().is_some_and(|s| s.enabled),
            "managed_by": managed_by,
            "error": row.and_then(|r| r.error.clone()),
            "install": row.and_then(|r| r.install.clone()).map(Value::Object),
            "tools": status.as_ref().map(|s| &s.tools).cloned().unwrap_or_default(),
            "sections": status.as_ref().map(|s| &s.sections).cloned().unwrap_or_default(),
            "hooks": status.as_ref().map(|s| &s.hooks).cloned().unwrap_or_default(),
            "channels": status.as_ref().map(|s| &s.channels).cloned().unwrap_or_default(),
            "jobs": status.as_ref().map(|s| &s.jobs).cloned().unwrap_or_default(),
            "routes": status.as_ref().map(|s| &s.routes).cloned().unwrap_or_default(),
            "requires": manifest.requires,
            "requires_env": manifest.requires_env,
            "settings": settings,
            "secrets_unreadable": secrets_unreadable,
        })
    }

    fn notify_change(&self) {
        if let Some(ref cb) = self.on_change {
            cb();
        }
    }
}

/// Strips a leading `/{plugin}` segment from `req.uri()` (preserving query string,
/// scheme, and authority), trimming trailing slashes on subpaths and normalizing
/// empty remainder to `"/"`.
pub fn strip_plugin_prefix(req: &mut Request, plugin: &str) {
    let orig = req.uri();
    let path = orig.path();
    let prefix = format!("/{plugin}");
    let raw_stripped = if let Some(rest) = path.strip_prefix(&prefix) {
        if rest.is_empty() {
            "/"
        } else if rest.starts_with('/') {
            rest
        } else {
            path
        }
    } else {
        path
    };
    let trimmed = raw_stripped.trim_end_matches('/');
    let stripped = if trimmed.is_empty() { "/" } else { trimmed };

    let mut path_and_query = stripped.to_string();
    if let Some(query) = orig.query() {
        path_and_query.push('?');
        path_and_query.push_str(query);
    }
    if let Ok(pq) = path_and_query.parse::<PathAndQuery>() {
        let mut parts = orig.clone().into_parts();
        parts.path_and_query = Some(pq);
        if let Ok(new_uri) = Uri::from_parts(parts) {
            *req.uri_mut() = new_uri;
        }
    }
}

fn resolve_setting(
    key: &str,
    spec: &ConfigField,
    row: Option<&PluginState>,
    secrets: &Map<String, Value>,
    profile_config: &Map<String, Value>,
) -> (Option<Value>, Option<&'static str>) {
    if let Some(v) = secrets.get(key) {
        return (Some(v.clone()), Some("admin"));
    }
    if let Some(r) = row {
        if let Some(v) = r.config.get(key) {
            return (Some(v.clone()), Some("admin"));
        }
    }
    if let Some(v) = profile_config.get(key) {
        return (Some(v.clone()), Some("profile"));
    }
    if let Some(ref d) = spec.default {
        if !d.is_null() {
            return (Some(d.clone()), Some("default"));
        }
    }
    (None, None)
}

fn check_setting_value(
    plugin: &str,
    key: &str,
    spec: &ConfigField,
    value: &Value,
) -> Result<Value, PluginError> {
    let ok = match spec.field_type {
        ConfigFieldType::String => value
            .as_str()
            .is_some_and(|s| s.chars().count() <= MAX_STRING_SETTING),
        ConfigFieldType::Integer => value.is_i64() || value.is_u64(),
        ConfigFieldType::Number => value.is_number(),
        ConfigFieldType::Boolean => value.is_boolean(),
    };
    if !ok {
        return Err(PluginError::config(
            plugin,
            format!("setting {key} must be a {}", spec.field_type.as_str()),
        ));
    }
    Ok(value.clone())
}

fn state_fingerprint(row: Option<&PluginState>) -> String {
    let Some(r) = row else {
        return String::new();
    };
    let payload = json!({
        "config": r.config,
        "secrets": r.secrets_enc,
        "install": r.install,
    });
    let encoded = serde_json::to_string(&payload).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(encoded.as_bytes());
    hex::encode(hasher.finalize())
}
