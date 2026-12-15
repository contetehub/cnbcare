//! Runtime model settings (`model_settings.py` port) on `agent_rt.agent_model_settings`,
//! `DynamicModelRouter` implementing `agent_proto::ModelRouter` with version-based auto-reload,
//! and `ModelAdmin` for dashboard/CLI CRUD + sealing `api_key_enc` via `secret_cipher`.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use agent_proto::{
    AssistantResult, LlmRequest, Message, ModelClient, ModelError, ModelErrorKind, ModelRouter,
    ModelSettings, OpenAIDialect, Provider, ReasoningEffort, StreamSink,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use thiserror::Error;
use tokio::sync::Mutex;
use tracing::{info, warn};
use uuid::Uuid;

use crate::db::retrying;
use crate::model_catalog::list_models;
use crate::model_entries::{
    dialect_as_str, parse_dialect, parse_provider, parse_reasoning, provider_as_str,
    reasoning_as_str, ModelEntry, PostgresModelEntryStore, MAX_ENTRIES,
};
use crate::profile::Profile;

pub const REFRESH_S: f64 = 5.0;
pub const TEST_TIMEOUT_S: f64 = 30.0;
pub const NO_SECRET_KEY: &str =
    "the service has no secret key (agent serve creates one in its home folder)";

#[derive(Debug, Error)]
pub enum ModelAdminError {
    #[error("{NO_SECRET_KEY}")]
    SecretKeyMissing,
    #[error("{message}")]
    Entry { code: &'static str, message: String },
    #[error("{message}")]
    Invalid { message: String },
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl ModelAdminError {
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::Entry {
            code: "not_found",
            message: message.into(),
        }
    }

    pub fn list_full(message: impl Into<String>) -> Self {
        Self::Entry {
            code: "list_full",
            message: message.into(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid {
            message: message.into(),
        }
    }
}

/// Raw stored row from `agent_rt.agent_model_settings`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredModelSettings {
    pub provider: Option<Provider>,
    pub model: Option<String>,
    pub base_url: Option<String>,
    pub reasoning: Option<ReasoningEffort>,
    pub dialect: Option<OpenAIDialect>,
    pub window_tokens: Option<i64>,
    pub api_key_enc: Option<String>,
    pub entry_id: Option<String>,
    pub version: i32,
}

impl StoredModelSettings {
    pub fn is_empty(&self) -> bool {
        self.provider.is_none()
            && self.model.is_none()
            && self.base_url.is_none()
            && self.reasoning.is_none()
            && self.dialect.is_none()
            && self.window_tokens.is_none()
            && self.api_key_enc.is_none()
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedModel {
    pub settings: ModelSettings,
    pub sources: BTreeMap<String, &'static str>,
    pub api_key_broken: bool,
    pub version: i32,
}

/// Decrypts an encrypted API key if present; returns `(plaintext, broken_flag)`.
pub fn decrypt_api_key(api_key_enc: Option<&str>, secret_key: Option<&str>) -> (String, bool) {
    let Some(sealed) = api_key_enc else {
        return (String::new(), false);
    };
    let Some(key_hex) = secret_key else {
        warn!("a stored API key cannot be read: {NO_SECRET_KEY}");
        return (String::new(), true);
    };
    match secret_cipher::decrypt_with(key_hex, sealed) {
        Ok(plain) => (plain, false),
        Err(_) => {
            warn!("the stored API key does not decrypt (was the secret key file replaced?)");
            (String::new(), true)
        }
    }
}

/// Resolves stored model settings over profile defaults (database > profile).
pub fn resolve_effective_model(
    profile: &Profile,
    stored: Option<&StoredModelSettings>,
    secret_key: Option<&str>,
) -> ResolvedModel {
    let mut settings = profile.resolve_model_settings();
    let default_stored = StoredModelSettings::default();
    let stored = stored.unwrap_or(&default_stored);
    let mut sources: BTreeMap<String, &'static str> = BTreeMap::new();

    if let Some(p) = stored.provider {
        settings.provider = p;
        sources.insert("provider".into(), "db");
    } else {
        sources.insert("provider".into(), "profile");
    }

    if let Some(ref m) = stored.model {
        settings.model = m.clone();
        sources.insert("model".into(), "db");
    } else {
        sources.insert("model".into(), "profile");
    }

    if let Some(ref u) = stored.base_url {
        settings.base_url = Some(u.clone());
        sources.insert("base_url".into(), "db");
    } else {
        sources.insert("base_url".into(), "profile");
    }

    if let Some(r) = stored.reasoning {
        settings.reasoning = Some(r);
        sources.insert("reasoning".into(), "db");
    } else {
        sources.insert("reasoning".into(), "profile");
    }

    if let Some(d) = stored.dialect {
        settings.dialect = Some(d);
        sources.insert("dialect".into(), "db");
    } else {
        sources.insert("dialect".into(), "profile");
    }

    if let Some(w) = stored.window_tokens {
        settings.window_tokens = Some(w);
        sources.insert("window_tokens".into(), "db");
    } else {
        sources.insert("window_tokens".into(), "profile");
    }

    let (api_key, broken) = decrypt_api_key(stored.api_key_enc.as_deref(), secret_key);
    sources.insert(
        "api_key".into(),
        if api_key.is_empty() { "unset" } else { "db" },
    );
    settings.api_key = api_key;

    ResolvedModel {
        settings,
        sources,
        api_key_broken: broken,
        version: stored.version,
    }
}

// ============================================================================
// PostgresModelSettingsStore (`agent_rt.agent_model_settings`)
// ============================================================================

#[derive(Debug, Clone)]
pub struct PostgresModelSettingsStore {
    pool: PgPool,
    agent: String,
}

impl PostgresModelSettingsStore {
    pub fn new(pool: PgPool, agent: impl Into<String>) -> Self {
        Self {
            pool,
            agent: agent.into(),
        }
    }

    pub async fn get(&self, tenant_id: &str) -> anyhow::Result<Option<StoredModelSettings>> {
        let pool = &self.pool;
        let agent = &self.agent;
        let row = retrying("load model settings", || async {
            sqlx::query(
                "SELECT provider, model, base_url, reasoning, dialect, window_tokens, \
                 api_key_enc, entry_id, version \
                 FROM agent_rt.agent_model_settings \
                 WHERE tenant_id = $1 AND agent = $2",
            )
            .bind(tenant_id)
            .bind(agent)
            .fetch_optional(pool)
            .await
        })
        .await?;

        let Some(r) = row else {
            return Ok(None);
        };
        let provider_str: Option<String> = r.try_get("provider")?;
        let reasoning_str: Option<String> = r.try_get("reasoning")?;
        let dialect_str: Option<String> = r.try_get("dialect")?;
        let window_tokens: Option<i32> = r.try_get("window_tokens")?;

        Ok(Some(StoredModelSettings {
            provider: provider_str.as_deref().and_then(parse_provider),
            model: r.try_get("model")?,
            base_url: r.try_get("base_url")?,
            reasoning: reasoning_str.as_deref().and_then(parse_reasoning),
            dialect: dialect_str.as_deref().and_then(parse_dialect),
            window_tokens: window_tokens.map(|w| w as i64),
            api_key_enc: r.try_get("api_key_enc")?,
            entry_id: r.try_get("entry_id")?,
            version: r.try_get("version")?,
        }))
    }

    pub async fn version(&self, tenant_id: &str) -> anyhow::Result<i32> {
        let pool = &self.pool;
        let agent = &self.agent;
        let row = retrying("model settings version", || async {
            sqlx::query(
                "SELECT version FROM agent_rt.agent_model_settings \
                 WHERE tenant_id = $1 AND agent = $2",
            )
            .bind(tenant_id)
            .bind(agent)
            .fetch_optional(pool)
            .await
        })
        .await?;

        match row {
            None => Ok(0),
            Some(r) => Ok(r.try_get("version")?),
        }
    }

    pub async fn save(
        &self,
        tenant_id: &str,
        settings: &StoredModelSettings,
    ) -> anyhow::Result<StoredModelSettings> {
        let pool = &self.pool;
        let agent = &self.agent;
        let provider = settings.provider.map(provider_as_str);
        let reasoning = settings.reasoning.map(reasoning_as_str);
        let dialect = settings.dialect.map(dialect_as_str);
        let window_tokens = settings.window_tokens.map(|w| w as i32);

        let version: i32 = retrying("save model settings", || async {
            let row = sqlx::query(
                "INSERT INTO agent_rt.agent_model_settings \
                 (tenant_id, agent, provider, model, base_url, reasoning, dialect, window_tokens, api_key_enc, entry_id) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
                 ON CONFLICT (tenant_id, agent) DO UPDATE SET \
                 provider = EXCLUDED.provider, \
                 model = EXCLUDED.model, \
                 base_url = EXCLUDED.base_url, \
                 reasoning = EXCLUDED.reasoning, \
                 dialect = EXCLUDED.dialect, \
                 window_tokens = EXCLUDED.window_tokens, \
                 api_key_enc = EXCLUDED.api_key_enc, \
                 entry_id = EXCLUDED.entry_id, \
                 version = agent_rt.agent_model_settings.version + 1, \
                 updated_at = now() \
                 RETURNING version",
            )
            .bind(tenant_id)
            .bind(agent)
            .bind(provider)
            .bind(&settings.model)
            .bind(&settings.base_url)
            .bind(reasoning)
            .bind(dialect)
            .bind(window_tokens)
            .bind(&settings.api_key_enc)
            .bind(&settings.entry_id)
            .fetch_one(pool)
            .await?;
            row.try_get("version")
        })
        .await?;

        let mut saved = settings.clone();
        saved.version = version;
        Ok(saved)
    }
}

// ============================================================================
// DynamicModelRouter (implements `agent_proto::ModelRouter`)
// ============================================================================

pub type ModelClientFactory =
    Arc<dyn Fn(&ModelSettings) -> Result<Arc<dyn ModelClient>, ModelError> + Send + Sync>;

struct DefaultReasoningClient {
    inner: Arc<dyn ModelClient>,
    default_reasoning: Option<ReasoningEffort>,
}

#[async_trait]
impl ModelClient for DefaultReasoningClient {
    async fn complete(
        &self,
        request: &LlmRequest,
        sink: Option<&dyn StreamSink>,
    ) -> Result<AssistantResult, ModelError> {
        if request.reasoning.is_none() && self.default_reasoning.is_some() {
            let mut patched = request.clone();
            patched.reasoning = self.default_reasoning;
            self.inner.complete(&patched, sink).await
        } else {
            self.inner.complete(request, sink).await
        }
    }
}

struct RouterState {
    checked_at: Option<Instant>,
    resolved: Option<ResolvedModel>,
    client: Option<Arc<dyn ModelClient>>,
}

struct SyncSnapshot {
    model_name: String,
    window_tokens: Option<i64>,
    settings: ModelSettings,
}

/// Auto-reloading `ModelRouter` backed by `agent_rt.agent_model_settings` and
/// `agent_rt.agent_model_entry`. Checks the DB `version` at most every `refresh_interval`
/// (default 5s) and rebuilds the client whenever `version` changes or `invalidate()` is called.
pub struct DynamicModelRouter {
    profile: Profile,
    settings_store: PostgresModelSettingsStore,
    entry_store: PostgresModelEntryStore,
    tenant_id: String,
    secret_key: Option<String>,
    factory: ModelClientFactory,
    refresh_interval: Duration,
    state: Mutex<RouterState>,
    snapshot: RwLock<SyncSnapshot>,
}

impl DynamicModelRouter {
    pub fn new(
        pool: PgPool,
        profile: Profile,
        tenant_id: impl Into<String>,
        secret_key: Option<String>,
        factory: ModelClientFactory,
    ) -> Self {
        let agent = profile.agent.name.clone();
        let initial = profile.resolve_model_settings();
        Self {
            settings_store: PostgresModelSettingsStore::new(pool.clone(), agent.clone()),
            entry_store: PostgresModelEntryStore::new(pool, agent),
            snapshot: RwLock::new(SyncSnapshot {
                model_name: initial.model.clone(),
                window_tokens: initial.window_tokens,
                settings: initial,
            }),
            profile,
            tenant_id: tenant_id.into(),
            secret_key,
            factory,
            refresh_interval: Duration::from_secs_f64(REFRESH_S),
            state: Mutex::new(RouterState {
                checked_at: None,
                resolved: None,
                client: None,
            }),
        }
    }

    pub fn with_refresh_interval(mut self, interval: Duration) -> Self {
        self.refresh_interval = interval;
        self
    }

    /// Forces the next call to re-check the database version immediately.
    pub async fn invalidate(&self) {
        let mut guard = self.state.lock().await;
        guard.checked_at = None;
    }

    /// Synchronous read of the last known model name (useful for tracing callbacks).
    pub fn model_name(&self) -> String {
        self.snapshot
            .read()
            .map(|s| s.model_name.clone())
            .unwrap_or_else(|_| self.profile.model.model.clone())
    }

    /// Synchronous read of the last known context window tokens.
    pub fn window_tokens(&self) -> Option<i64> {
        self.snapshot
            .read()
            .ok()
            .and_then(|s| s.window_tokens)
            .or(self.profile.context.window_tokens)
    }

    pub async fn current_resolved(&self) -> Result<ResolvedModel, ModelError> {
        let mut guard = self.state.lock().await;
        if let (Some(resolved), Some(checked)) = (&guard.resolved, guard.checked_at) {
            if checked.elapsed() < self.refresh_interval {
                return Ok(resolved.clone());
            }
        }

        let version = self
            .settings_store
            .version(&self.tenant_id)
            .await
            .map_err(|err| ModelError::new(ModelErrorKind::Transient, err.to_string()))?;

        let needs_reload = guard
            .resolved
            .as_ref()
            .map(|r| r.version != version)
            .unwrap_or(true);

        if needs_reload {
            let stored = self
                .settings_store
                .get(&self.tenant_id)
                .await
                .map_err(|err| ModelError::new(ModelErrorKind::Transient, err.to_string()))?;
            let resolved =
                resolve_effective_model(&self.profile, stored.as_ref(), self.secret_key.as_deref());
            if guard.resolved.is_some() {
                info!(version = resolved.version, "model settings version in effect");
            }
            if let Ok(mut snap) = self.snapshot.write() {
                snap.model_name = resolved.settings.model.clone();
                snap.window_tokens = resolved.settings.window_tokens;
                snap.settings = resolved.settings.clone();
            }
            guard.resolved = Some(resolved);
            guard.client = None;
        }

        guard.checked_at = Some(Instant::now());
        Ok(guard.resolved.clone().expect("resolved just populated"))
    }

    fn wrap_client(
        &self,
        settings: &ModelSettings,
    ) -> Result<Arc<dyn ModelClient>, ModelError> {
        let raw = (self.factory)(settings)?;
        if settings.reasoning.is_some() {
            Ok(Arc::new(DefaultReasoningClient {
                inner: raw,
                default_reasoning: settings.reasoning,
            }))
        } else {
            Ok(raw)
        }
    }

    fn settings_of_entry(&self, entry: &ModelEntry) -> ModelSettings {
        let (api_key, _) = decrypt_api_key(entry.api_key_enc.as_deref(), self.secret_key.as_deref());
        let base = self.profile.resolve_model_settings();
        ModelSettings {
            provider: entry.provider,
            model: entry.model.clone(),
            api_key,
            base_url: entry.base_url.clone(),
            timeout_s: base.timeout_s,
            reasoning: entry.reasoning,
            dialect: entry.dialect,
            window_tokens: entry.window_tokens.or(self.profile.context.window_tokens),
        }
    }
}

#[async_trait]
impl ModelRouter for DynamicModelRouter {
    async fn current(&self) -> Result<Arc<dyn ModelClient>, ModelError> {
        let resolved = self.current_resolved().await?;
        let mut guard = self.state.lock().await;
        if let Some(ref client) = guard.client {
            return Ok(Arc::clone(client));
        }
        let client = self.wrap_client(&resolved.settings)?;
        guard.client = Some(Arc::clone(&client));
        Ok(client)
    }

    async fn by_entry(&self, entry_id: Option<&str>) -> Result<Arc<dyn ModelClient>, ModelError> {
        let Some(id) = entry_id else {
            return self.current().await;
        };
        let entry = self
            .entry_store
            .get(&self.tenant_id, id)
            .await
            .map_err(|err| ModelError::new(ModelErrorKind::Transient, err.to_string()))?
            .ok_or_else(|| {
                ModelError::config("entry_id", format!("no such model entry {id:?}"))
            })?;
        let settings = self.settings_of_entry(&entry);
        self.wrap_client(&settings)
    }

    async fn current_settings(&self) -> ModelSettings {
        match self.current_resolved().await {
            Ok(resolved) => resolved.settings,
            Err(_) => self
                .snapshot
                .read()
                .map(|s| s.settings.clone())
                .unwrap_or_else(|_| self.profile.resolve_model_settings()),
        }
    }
}

// ============================================================================
// ModelAdmin (CRUD for `agent_model_settings` & `agent_model_entry` + ping/catalog)
// ============================================================================

pub struct ModelAdmin {
    profile: Profile,
    settings_store: PostgresModelSettingsStore,
    entry_store: PostgresModelEntryStore,
    tenant_id: String,
    secret_key: Option<String>,
    router: Option<Arc<DynamicModelRouter>>,
    factory: ModelClientFactory,
    writing: Mutex<()>,
}

impl ModelAdmin {
    pub fn new(
        pool: PgPool,
        profile: Profile,
        tenant_id: impl Into<String>,
        secret_key: Option<String>,
        factory: ModelClientFactory,
        router: Option<Arc<DynamicModelRouter>>,
    ) -> Self {
        let agent = profile.agent.name.clone();
        Self {
            settings_store: PostgresModelSettingsStore::new(pool.clone(), agent.clone()),
            entry_store: PostgresModelEntryStore::new(pool, agent),
            profile,
            tenant_id: tenant_id.into(),
            secret_key,
            router,
            factory,
            writing: Mutex::new(()),
        }
    }

    pub async fn resolved(&self) -> anyhow::Result<ResolvedModel> {
        let stored = self.settings_store.get(&self.tenant_id).await?;
        Ok(resolve_effective_model(
            &self.profile,
            stored.as_ref(),
            self.secret_key.as_deref(),
        ))
    }

    pub async fn show(&self) -> anyhow::Result<Value> {
        let stored = self.settings_store.get(&self.tenant_id).await?;
        let resolved =
            resolve_effective_model(&self.profile, stored.as_ref(), self.secret_key.as_deref());
        let s = &resolved.settings;
        Ok(json!({
            "provider": provider_as_str(s.provider),
            "model": s.model,
            "base_url": s.base_url,
            "reasoning": s.reasoning.map(reasoning_as_str),
            "dialect": s.dialect.map(dialect_as_str),
            "window_tokens": s.window_tokens,
            "api_key": secret_cipher::mask_secret(&s.api_key),
            "api_key_broken": resolved.api_key_broken,
            "sources": resolved.sources,
            "stored": stored.as_ref().is_some_and(|st| !st.is_empty()),
            "entry_id": stored.as_ref().and_then(|st| st.entry_id.clone()),
            "version": resolved.version,
        }))
    }

    pub async fn update(&self, changes: &Map<String, Value>) -> Result<Value, ModelAdminError> {
        let _write_lock = self.writing.lock().await;
        let mut next = self
            .settings_store
            .get(&self.tenant_id)
            .await?
            .unwrap_or_default();
        let mut changed = Vec::new();
        next.entry_id = None;

        if let Some(v) = changes.get("provider") {
            next.provider = parse_opt_provider(v)?;
            changed.push("provider");
        }
        if let Some(v) = changes.get("model") {
            next.model = parse_opt_str(v, "model")?;
            validate_model_name(next.model.as_deref())?;
            changed.push("model");
        }
        if let Some(v) = changes.get("base_url") {
            next.base_url = parse_opt_str(v, "base_url")?;
            validate_base_url(next.base_url.as_deref())?;
            changed.push("base_url");
        }
        if let Some(v) = changes.get("reasoning") {
            next.reasoning = parse_opt_reasoning(v)?;
            changed.push("reasoning");
        }
        if let Some(v) = changes.get("dialect") {
            next.dialect = parse_opt_dialect(v)?;
            changed.push("dialect");
        }
        if let Some(v) = changes.get("window_tokens") {
            next.window_tokens = parse_opt_window(v)?;
            changed.push("window_tokens");
        }
        if let Some(v) = changes.get("api_key") {
            if v.is_null() {
                next.api_key_enc = None;
                changed.push("api_key");
            } else if let Some(key) = v.as_str() {
                if !key.is_empty() {
                    next.api_key_enc = self.seal_api_key(Some(key))?;
                    changed.push("api_key");
                }
            } else {
                return Err(ModelAdminError::invalid("api_key must be a string or null"));
            }
        }

        self.save_settings(&next, &changed).await?;
        drop(_write_lock);
        Ok(self.show().await?)
    }

    pub async fn clear(&self) -> Result<Value, ModelAdminError> {
        let _write_lock = self.writing.lock().await;
        let current = self
            .settings_store
            .get(&self.tenant_id)
            .await?
            .unwrap_or_default();
        let cleared = StoredModelSettings {
            version: current.version,
            ..StoredModelSettings::default()
        };
        self.save_settings(&cleared, &["all"]).await?;
        drop(_write_lock);
        Ok(self.show().await?)
    }

    pub async fn test(&self) -> anyhow::Result<Value> {
        let settings = self.resolved().await?.settings;
        Ok(self.ping(&settings).await)
    }

    pub async fn list_provider_models(
        &self,
        trying: &Map<String, Value>,
        entry_id: Option<&str>,
    ) -> Result<Value, ModelAdminError> {
        let mut settings = if let Some(id) = entry_id {
            let entry = self.require_entry(id).await?;
            self.settings_of_entry(&entry)
        } else {
            self.resolved().await?.settings
        };

        let original_provider = settings.provider;
        let mut explicit_base_url = false;

        if let Some(v) = trying.get("provider").and_then(Value::as_str) {
            if !v.is_empty() {
                if let Some(p) = parse_provider(v) {
                    settings.provider = p;
                }
            }
        }
        if let Some(v) = trying.get("base_url").and_then(Value::as_str) {
            if !v.is_empty() {
                settings.base_url = Some(v.to_string());
                explicit_base_url = true;
            }
        }
        if let Some(v) = trying.get("api_key").and_then(Value::as_str) {
            if !v.is_empty() {
                settings.api_key = v.to_string();
            }
        }
        if settings.provider != original_provider && !explicit_base_url {
            settings.base_url = None;
        }

        match list_models(&settings).await {
            Ok(models) => Ok(json!({ "ok": true, "models": models })),
            Err(err) => Ok(json!({
                "ok": false,
                "models": [],
                "error_kind": err.kind.to_string(),
            })),
        }
    }

    pub async fn entries(&self) -> anyhow::Result<Value> {
        let active = self.active_entry_id().await?;
        let list = self.entry_store.list(&self.tenant_id).await?;
        let shown: Vec<Value> = list
            .iter()
            .map(|e| self.shown_entry(e, active.as_deref()))
            .collect();
        Ok(json!({ "entries": shown }))
    }

    pub async fn add_entry(&self, fields: &Map<String, Value>) -> Result<Value, ModelAdminError> {
        let existing = self.entry_store.list(&self.tenant_id).await?;
        if existing.len() >= MAX_ENTRIES {
            return Err(ModelAdminError::list_full(format!(
                "the list holds at most {MAX_ENTRIES} models"
            )));
        }

        let label = fields
            .get("label")
            .and_then(Value::as_str)
            .ok_or_else(|| ModelAdminError::invalid("label is required"))?
            .to_string();
        validate_label(&label)?;

        let provider_str = fields
            .get("provider")
            .and_then(Value::as_str)
            .ok_or_else(|| ModelAdminError::invalid("provider is required"))?;
        let provider = parse_provider(provider_str)
            .ok_or_else(|| ModelAdminError::invalid(format!("invalid provider {provider_str:?}")))?;

        let model = fields
            .get("model")
            .and_then(Value::as_str)
            .ok_or_else(|| ModelAdminError::invalid("model is required"))?
            .to_string();
        validate_model_name(Some(&model))?;

        let base_url = match fields.get("base_url") {
            Some(v) => parse_opt_str(v, "base_url")?,
            None => None,
        };
        validate_base_url(base_url.as_deref())?;

        let reasoning = match fields.get("reasoning") {
            Some(v) => parse_opt_reasoning(v)?,
            None => None,
        };
        let dialect = match fields.get("dialect") {
            Some(v) => parse_opt_dialect(v)?,
            None => None,
        };
        let window_tokens = match fields.get("window_tokens") {
            Some(v) => parse_opt_window(v)?,
            None => None,
        };
        let api_key = match fields.get("api_key") {
            Some(v) => parse_opt_str(v, "api_key")?,
            None => None,
        };

        let entry = ModelEntry {
            id: Uuid::new_v4().simple().to_string(),
            label,
            provider,
            model,
            base_url,
            reasoning,
            dialect,
            api_key_enc: self.seal_api_key(api_key.as_deref())?,
            window_tokens,
        };
        self.entry_store.save(&self.tenant_id, &entry).await?;
        info!(entry_id = %entry.id, "model added to the list");
        Ok(self.shown_entry(&entry, None))
    }

    pub async fn update_entry(
        &self,
        entry_id: &str,
        changes: &Map<String, Value>,
    ) -> Result<Value, ModelAdminError> {
        let mut entry = self.require_entry(entry_id).await?;
        let mut changed = Vec::new();

        if let Some(v) = changes.get("label") {
            let label = v
                .as_str()
                .ok_or_else(|| ModelAdminError::invalid("label must be a string"))?
                .to_string();
            validate_label(&label)?;
            entry.label = label;
            changed.push("label");
        }
        if let Some(v) = changes.get("provider") {
            let p_str = v
                .as_str()
                .ok_or_else(|| ModelAdminError::invalid("provider must be a string"))?;
            entry.provider = parse_provider(p_str)
                .ok_or_else(|| ModelAdminError::invalid(format!("invalid provider {p_str:?}")))?;
            changed.push("provider");
        }
        if let Some(v) = changes.get("model") {
            let m = v
                .as_str()
                .ok_or_else(|| ModelAdminError::invalid("model must be a string"))?
                .to_string();
            validate_model_name(Some(&m))?;
            entry.model = m;
            changed.push("model");
        }
        if let Some(v) = changes.get("base_url") {
            entry.base_url = parse_opt_str(v, "base_url")?;
            validate_base_url(entry.base_url.as_deref())?;
            changed.push("base_url");
        }
        if let Some(v) = changes.get("reasoning") {
            entry.reasoning = parse_opt_reasoning(v)?;
            changed.push("reasoning");
        }
        if let Some(v) = changes.get("dialect") {
            entry.dialect = parse_opt_dialect(v)?;
            changed.push("dialect");
        }
        if let Some(v) = changes.get("window_tokens") {
            entry.window_tokens = parse_opt_window(v)?;
            changed.push("window_tokens");
        }
        if let Some(v) = changes.get("api_key") {
            if v.is_null() {
                entry.api_key_enc = None;
                changed.push("api_key");
            } else if let Some(key) = v.as_str() {
                if !key.is_empty() {
                    entry.api_key_enc = self.seal_api_key(Some(key))?;
                    changed.push("api_key");
                }
            } else {
                return Err(ModelAdminError::invalid("api_key must be a string or null"));
            }
        }

        self.entry_store.save(&self.tenant_id, &entry).await?;
        let active = self.active_entry_id().await?;
        if active.as_deref() == Some(entry.id.as_str()) {
            self.apply_entry(&entry).await?;
        }
        info!(
            entry_id = %entry.id,
            changed = %if changed.is_empty() { "nothing".to_string() } else { changed.join(", ") },
            "model entry changed"
        );
        Ok(self.shown_entry(&entry, active.as_deref()))
    }

    pub async fn delete_entry(&self, entry_id: &str) -> Result<(), ModelAdminError> {
        self.require_entry(entry_id).await?;
        self.entry_store.delete(&self.tenant_id, entry_id).await?;
        let _write_lock = self.writing.lock().await;
        if let Some(mut stored) = self.settings_store.get(&self.tenant_id).await? {
            if stored.entry_id.as_deref() == Some(entry_id) {
                stored.entry_id = None;
                self.save_settings(&stored, &["entry"]).await?;
            }
        }
        info!(entry_id = %entry_id, "model removed from the list");
        Ok(())
    }

    pub async fn use_entry(&self, entry_id: &str) -> Result<Value, ModelAdminError> {
        let entry = self.require_entry(entry_id).await?;
        self.apply_entry(&entry).await?;
        Ok(self.show().await?)
    }

    pub async fn test_entry(&self, entry_id: &str) -> Result<Value, ModelAdminError> {
        let entry = self.require_entry(entry_id).await?;
        let settings = self.settings_of_entry(&entry);
        Ok(self.ping(&settings).await)
    }

    async fn ping(&self, settings: &ModelSettings) -> Value {
        let request = LlmRequest {
            system: "Reply with the single word OK.".to_string(),
            messages: vec![Message::user("ping")],
            tools: Vec::new(),
            max_output_tokens: 16,
            reasoning: Some(ReasoningEffort::Off),
        };
        let started = Instant::now();
        let client = match (self.factory)(settings) {
            Ok(c) => c,
            Err(err) => {
                return json!({
                    "ok": false,
                    "model": settings.model,
                    "error_kind": err.kind.to_string(),
                });
            }
        };

        let fut = client.complete(&request, None);
        match tokio::time::timeout(Duration::from_secs_f64(TEST_TIMEOUT_S), fut).await {
            Ok(Ok(_)) => {
                let latency_ms = started.elapsed().as_millis() as u64;
                json!({
                    "ok": true,
                    "model": settings.model,
                    "latency_ms": latency_ms,
                })
            }
            Ok(Err(err)) => json!({
                "ok": false,
                "model": settings.model,
                "error_kind": err.kind.to_string(),
            }),
            Err(_) => json!({
                "ok": false,
                "model": settings.model,
                "error_kind": "timeout",
            }),
        }
    }

    async fn active_entry_id(&self) -> anyhow::Result<Option<String>> {
        Ok(self
            .settings_store
            .get(&self.tenant_id)
            .await?
            .and_then(|s| s.entry_id))
    }

    async fn require_entry(&self, entry_id: &str) -> Result<ModelEntry, ModelAdminError> {
        self.entry_store
            .get(&self.tenant_id, entry_id)
            .await?
            .ok_or_else(|| ModelAdminError::not_found("no such model in the list"))
    }

    fn seal_api_key(&self, api_key: Option<&str>) -> Result<Option<String>, ModelAdminError> {
        let Some(raw) = api_key.filter(|k| !k.is_empty()) else {
            return Ok(None);
        };
        let Some(ref secret_key) = self.secret_key else {
            return Err(ModelAdminError::SecretKeyMissing);
        };
        let sealed = secret_cipher::encrypt_with(secret_key, raw)
            .map_err(|err| ModelAdminError::invalid(err.to_string()))?;
        Ok(Some(sealed))
    }

    fn settings_of_entry(&self, entry: &ModelEntry) -> ModelSettings {
        let (api_key, _) = decrypt_api_key(entry.api_key_enc.as_deref(), self.secret_key.as_deref());
        let base = self.profile.resolve_model_settings();
        ModelSettings {
            provider: entry.provider,
            model: entry.model.clone(),
            api_key,
            base_url: entry.base_url.clone(),
            timeout_s: base.timeout_s,
            reasoning: entry.reasoning,
            dialect: entry.dialect,
            window_tokens: entry.window_tokens.or(self.profile.context.window_tokens),
        }
    }

    fn shown_entry(&self, entry: &ModelEntry, active: Option<&str>) -> Value {
        let (api_key, broken) =
            decrypt_api_key(entry.api_key_enc.as_deref(), self.secret_key.as_deref());
        json!({
            "id": entry.id,
            "label": entry.label,
            "provider": provider_as_str(entry.provider),
            "model": entry.model,
            "base_url": entry.base_url,
            "reasoning": entry.reasoning.map(reasoning_as_str),
            "dialect": entry.dialect.map(dialect_as_str),
            "window_tokens": entry.window_tokens,
            "api_key": secret_cipher::mask_secret(&api_key),
            "has_key": entry.api_key_enc.is_some(),
            "api_key_broken": broken,
            "active": active == Some(entry.id.as_str()),
        })
    }

    async fn apply_entry(&self, entry: &ModelEntry) -> Result<(), ModelAdminError> {
        let _write_lock = self.writing.lock().await;
        let current = self
            .settings_store
            .get(&self.tenant_id)
            .await?
            .unwrap_or_default();
        let applied = StoredModelSettings {
            provider: Some(entry.provider),
            model: Some(entry.model.clone()),
            base_url: entry.base_url.clone(),
            reasoning: entry.reasoning,
            dialect: entry.dialect,
            window_tokens: entry.window_tokens,
            api_key_enc: entry.api_key_enc.clone(),
            entry_id: Some(entry.id.clone()),
            version: current.version,
        };
        self.save_settings(&applied, &["entry"]).await?;
        Ok(())
    }

    async fn save_settings(
        &self,
        settings: &StoredModelSettings,
        changed: &[&str],
    ) -> anyhow::Result<()> {
        let saved = self.settings_store.save(&self.tenant_id, settings).await?;
        info!(
            version = saved.version,
            changed = %if changed.is_empty() { "nothing".to_string() } else { changed.join(", ") },
            "model settings changed"
        );
        if let Some(ref router) = self.router {
            router.invalidate().await;
        }
        Ok(())
    }
}

fn validate_label(label: &str) -> Result<(), ModelAdminError> {
    let len = label.chars().count();
    if len == 0 || len > 100 {
        return Err(ModelAdminError::invalid("label must be 1 to 100 characters"));
    }
    Ok(())
}

fn validate_model_name(model: Option<&str>) -> Result<(), ModelAdminError> {
    if let Some(m) = model {
        let len = m.chars().count();
        if len == 0 || len > 200 {
            return Err(ModelAdminError::invalid("model must be 1 to 200 characters"));
        }
    }
    Ok(())
}

fn validate_base_url(base_url: Option<&str>) -> Result<(), ModelAdminError> {
    if let Some(u) = base_url {
        if !(u.starts_with("http://") || u.starts_with("https://")) || u.chars().count() > 500 {
            return Err(ModelAdminError::invalid(
                "base_url must start with http:// or https:// and be at most 500 characters",
            ));
        }
    }
    Ok(())
}

fn parse_opt_str(val: &Value, field: &str) -> Result<Option<String>, ModelAdminError> {
    if val.is_null() {
        Ok(None)
    } else if let Some(s) = val.as_str() {
        Ok(Some(s.to_string()))
    } else {
        Err(ModelAdminError::invalid(format!(
            "{field} must be a string or null"
        )))
    }
}

fn parse_opt_provider(val: &Value) -> Result<Option<Provider>, ModelAdminError> {
    if val.is_null() {
        return Ok(None);
    }
    let Some(s) = val.as_str() else {
        return Err(ModelAdminError::invalid("provider must be a string or null"));
    };
    parse_provider(s)
        .map(Some)
        .ok_or_else(|| ModelAdminError::invalid(format!("invalid provider {s:?}")))
}

fn parse_opt_reasoning(val: &Value) -> Result<Option<ReasoningEffort>, ModelAdminError> {
    if val.is_null() {
        return Ok(None);
    }
    let Some(s) = val.as_str() else {
        return Err(ModelAdminError::invalid(
            "reasoning must be a string or null",
        ));
    };
    parse_reasoning(s)
        .map(Some)
        .ok_or_else(|| ModelAdminError::invalid(format!("invalid reasoning {s:?}")))
}

fn parse_opt_dialect(val: &Value) -> Result<Option<OpenAIDialect>, ModelAdminError> {
    if val.is_null() {
        return Ok(None);
    }
    let Some(s) = val.as_str() else {
        return Err(ModelAdminError::invalid("dialect must be a string or null"));
    };
    parse_dialect(s)
        .map(Some)
        .ok_or_else(|| ModelAdminError::invalid(format!("invalid dialect {s:?}")))
}

fn parse_opt_window(val: &Value) -> Result<Option<i64>, ModelAdminError> {
    if val.is_null() {
        return Ok(None);
    }
    let Some(n) = val.as_i64() else {
        return Err(ModelAdminError::invalid(
            "window_tokens must be an integer or null",
        ));
    };
    if !(4000..=2_000_000).contains(&n) {
        return Err(ModelAdminError::invalid(
            "window_tokens must be between 4000 and 2000000",
        ));
    }
    Ok(Some(n))
}
