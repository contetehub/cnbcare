//! Runtime assembly: discovers bundled/agent/installed plugins, registers the
//! built-in Rust plugins alongside dynamic plugins,
//! and wires PostgreSQL stores, model router, case engine, turn runner, dispatcher,
//! proactive outbox, channel hub, and activity views.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use agent_proto::{
    CaseServicePort, ChannelAdapter, ChannelHost, ChatHistoryReader, GuardScannerPort,
    InboundMessage, MemoryBackend, ModelClient, ModelError, ModelRouter, ModelSettings,
    PluginDbMigrator, ProactiveSender, Provider, RoleBrief, RoleDirectory, RoleError, RoleTable,
    ServiceHub, SessionStore, TokenBudgetSpentError, TokenMeter, TokenUsagePort, TraceStop, Tracer,
    TurnRunnerPort, TurnTrace, Usage, DEFAULT_TENANT, MAX_TOOL_DESCRIPTION_CHARS,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use core_context::{GuardScanner, MEMORY_TOOL_DESCRIPTION};
use core_llm_tools::{model_from_settings, EchoModel};
use core_loop::TurnRunner;
use runtime_cases_plugins::{
    CaseEngine, CaseSpecsProvider, CasesConfigProvider, PluginHost, PluginInstaller, PluginManager,
    PluginOrigin, PluginRootsFn, TimezoneProvider,
};
use runtime_dispatch::{
    check_token_budget, local_day_start, Activity, BeforeTurnHook, ChannelHub, ChannelsProvider,
    DeliverySettings, DispatchSettings, Dispatcher, HeardHook, LiveAgent, LiveAgentSnapshot,
    NestedTurnDelegator, ObserversProvider, OverBudgetHook, ProactiveService, RefreshHook,
    CLOSE_GRACE_S, DISPATCHER_CLOSE_GRACE_S,
};
use runtime_store::{
    load_profile, AgentDatabase, AgentSettingsStore, DynamicModelRouter, ModelAdmin,
    ModelClientFactory, PostgresCaseStore, PostgresIngressStore, PostgresMemoryBackend,
    PostgresPluginDbMigrator, PostgresPluginStateStore, PostgresSessionLocks, PostgresSessionStore,
    PostgresTracer, Profile, ServiceHome,
};
use tracing::warn;

use crate::assembly::{
    core_tool_descriptors, DynamicCompactor, DynamicHookPipeline, DynamicPromptEngine,
    DynamicToolExecutor, LateChannelHost, SharedSettings,
};

pub const DATABASE_URL_ENV: &str = "AGENT_DATABASE_URL";
pub const MIGRATION_URL_ENV: &str = "AGENT_MIGRATION_DATABASE_URL";
pub const BUNDLED_PLUGINS_DIR_ENV: &str = "AGENT_BUNDLED_PLUGINS_DIR";

/// Dựng và kiểm bảng nhân sự từ các plugin đang bật: `requires` (luật 1), `check_roles` (luật 2–6)
/// rồi `check_tool_audience` (luật 7: công cụ `Internal` chỉ ở nhân sự không mặc định, không chủ động,
/// có khai kênh, và cả hai làn phải có nhân sự), cuối cùng `check_delegates` (luật 8: danh sách cấp dưới
/// khép kín, sâu một tầng).
fn role_table(
    host: &PluginHost,
    tools: &DynamicToolExecutor,
    settings: &SharedSettings,
) -> Result<RoleTable, RoleError> {
    if let Some((plugin, req)) = host.missing_requires().into_iter().next() {
        return Err(RoleError(format!(
            "nhân sự {plugin} cần plugin {req} đang bật; thêm \"{req}\" vào [plugins] enabled"
        )));
    }
    let contributions = host.contributions();
    let table = agent_proto::check_roles(
        contributions.roles,
        &tools.known_tool_names(),
        !contributions.cases.is_empty(),
        settings.current_sync().profile.agent.require_roles,
    )?;
    agent_proto::check_tool_audience(&table, &tools.known_tool_audience())?;
    agent_proto::check_delegates(&table)?;
    Ok(table)
}

/// Danh bạ nhân sự cho plugin, đọc bảng của snapshot đang chạy (`current()` tự dựng lại khi bản cũ).
struct LiveRoleDirectory(LiveAgent);

impl RoleDirectory for LiveRoleDirectory {
    fn role_for(&self, channel: &str, proactive: bool) -> Option<RoleBrief> {
        let roles = self.0.current().roles?;
        let entry = roles.pick(channel, proactive)?;
        Some(RoleBrief {
            role: entry.plugin.clone(),
            title: entry.spec.title.clone(),
        })
    }
}

/// Locates the bundled plugins directory in priority order:
/// 1. `AGENT_BUNDLED_PLUGINS_DIR` env var
/// 2. `<profile_dir>/../../plugins` (when `--profile` is inside `<root>/agents/<name>`)
/// 3. `./plugins`
/// 4. `./backend/apps/agent/plugins`
/// 5. `/app/backend/apps/agent/plugins`
pub fn find_bundled_plugins_dir(profile_path: Option<&Path>) -> Option<PathBuf> {
    if let Ok(env_dir) = std::env::var(BUNDLED_PLUGINS_DIR_ENV) {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_dir() {
                return Some(p);
            }
        }
    }

    if let Some(pp) = profile_path {
        let base = if pp.is_dir() {
            pp.to_path_buf()
        } else {
            pp.parent().map(Path::to_path_buf).unwrap_or_default()
        };
        let canonical = std::fs::canonicalize(&base).unwrap_or(base);
        if let Some(root) = canonical.parent().and_then(|p| p.parent()) {
            let candidate = root.join("plugins");
            if candidate.is_dir() {
                return Some(candidate);
            }
        }
    }

    for candidate in [
        PathBuf::from("./plugins"),
        PathBuf::from("./backend/apps/agent/plugins"),
        PathBuf::from("/app/backend/apps/agent/plugins"),
    ] {
        if candidate.is_dir() {
            return Some(candidate);
        }
    }

    None
}

/// Builds the ordered `(PluginOrigin, PathBuf)` discovery roots for an agent.
pub fn plugin_roots_for(
    profile: &Profile,
    profile_path: Option<&Path>,
    home: &ServiceHome,
) -> Vec<(PluginOrigin, PathBuf)> {
    let mut roots = Vec::new();
    if let Some(bundled) = find_bundled_plugins_dir(profile_path) {
        roots.push((PluginOrigin::Bundled, bundled));
    }
    if let Some(own) = profile.plugins_dir() {
        if own.is_dir() {
            roots.push((PluginOrigin::Agent, own));
        }
    }
    roots.push((PluginOrigin::Installed, home.installed_dir()));
    roots
}

/// Builds the service environment map: process environment overlaid with `ServiceHome::settings()`.
pub fn build_service_env(home: &ServiceHome) -> anyhow::Result<BTreeMap<String, String>> {
    let mut env: BTreeMap<String, String> = std::env::vars().collect();
    for (k, v) in home.settings()? {
        env.insert(k, v);
    }
    Ok(env)
}

/// Echo `ModelRouter` used when `--fake` is passed (no external LLM provider or API key).
pub struct FakeModelRouter {
    client: Arc<dyn ModelClient>,
    settings: ModelSettings,
}

impl FakeModelRouter {
    pub fn new(profile: &Profile) -> Self {
        Self {
            client: Arc::new(EchoModel::new()),
            settings: ModelSettings {
                provider: Provider::OpenaiCompatible,
                model: "echo".to_string(),
                api_key: String::new(),
                base_url: None,
                timeout_s: profile.model.timeout_s,
                reasoning: None,
                dialect: None,
                window_tokens: profile.context.window_tokens,
            },
        }
    }
}

#[async_trait]
impl ModelRouter for FakeModelRouter {
    async fn current(&self) -> Result<Arc<dyn ModelClient>, ModelError> {
        Ok(Arc::clone(&self.client))
    }

    async fn by_entry(&self, _entry_id: Option<&str>) -> Result<Arc<dyn ModelClient>, ModelError> {
        Ok(Arc::clone(&self.client))
    }

    async fn current_settings(&self) -> ModelSettings {
        self.settings.clone()
    }
}

/// `TokenMeter` của harness: hỏi đúng hook trần của dispatcher và ghi vào đúng sổ `agent_turn` của lượt chat.
struct HarnessTokenMeter {
    tenant_id: String,
    settings: Arc<SharedSettings>,
    over_budget: OverBudgetHook,
    tracer: Arc<PostgresTracer>,
}

#[async_trait]
impl TokenMeter for HarnessTokenMeter {
    async fn check(&self, session_id: &str) -> anyhow::Result<()> {
        // Như `before_turn` của lượt chat: đọc trần mới nhất, đọc hỏng thì dùng bản đang có.
        if let Err(err) = self.settings.refresh(false).await {
            warn!(error = %err, "settings not refreshed before a token budget check");
        }
        match (self.over_budget)(self.tenant_id.clone(), session_id.to_string()).await? {
            Some(reason) => Err(TokenBudgetSpentError(reason).into()),
            None => Ok(()),
        }
    }

    async fn record(&self, session_id: &str, started_at: DateTime<Utc>, calls: i32, usage: Usage) {
        let trace = TurnTrace {
            turn_id: uuid::Uuid::new_v4().to_string(),
            tenant_id: self.tenant_id.clone(),
            session_id: session_id.to_string(),
            user_id: None,
            channel: None,
            started_at,
            duration_s: (Utc::now() - started_at).as_seconds_f64(),
            stop: TraceStop::Completed,
            steps: calls,
            usage,
            compactions: 0,
            error_kind: None,
            events: Vec::new(),
        };
        if let Err(err) = self.tracer.record(&trace).await {
            warn!(session_id, error = %err, "tokens of a plugin's model call not recorded");
        }
    }
}

/// Complete wired pure-Rust runtime backing both `agent serve` and CLI subcommands.
pub struct AppRuntime {
    pub profile: Profile,
    pub db: AgentDatabase,
    migrator_db: Option<AgentDatabase>,
    pub tenant_id: String,
    pub fake: bool,
    pub dynamic_model: Option<Arc<DynamicModelRouter>>,
    pub model_router: Arc<dyn ModelRouter>,
    pub model_admin: Arc<ModelAdmin>,
    pub settings: Arc<SharedSettings>,
    pub sessions: Arc<PostgresSessionStore>,
    pub tracer: Arc<PostgresTracer>,
    pub memory_backend: Arc<PostgresMemoryBackend>,
    pub locks: PostgresSessionLocks,
    pub cases: Arc<CaseEngine>,
    pub plugin_host: Arc<PluginHost>,
    pub plugin_manager: Arc<PluginManager>,
    pub tools: Arc<DynamicToolExecutor>,
    pub prompt: Arc<DynamicPromptEngine>,
    pub compactor: Arc<DynamicCompactor>,
    pub turn_runner: Arc<TurnRunner>,
    pub live: LiveAgent,
    pub dispatcher: Dispatcher,
    pub channel_hub: Arc<ChannelHub>,
    pub activity: Activity,
    last_roles: Arc<RwLock<Option<Arc<RoleTable>>>>,
}

impl AppRuntime {
    /// Connects PostgreSQL and wires the full agent stack without starting plugins yet.
    /// Call [`AppRuntime::start`] (after optional `plugin_host.set_self_url(...)`) to load plugins
    /// and apply stored runtime settings.
    pub async fn build(
        profile_path: &Path,
        home_path: &Path,
        db_url: &str,
        fake: bool,
    ) -> anyhow::Result<Self> {
        let profile = load_profile(profile_path)?;
        let home = ServiceHome::new(home_path);
        home.ensure_dirs()?;
        let secret_key = home.secret_key()?;
        let env = build_service_env(&home)?;

        let db = AgentDatabase::connect(db_url).await?;
        let pool = db.pool().clone();

        // Optional dedicated migration pool when AGENT_MIGRATION_DATABASE_URL is configured.
        let migrator_db = match std::env::var(MIGRATION_URL_ENV) {
            Ok(url) if !url.trim().is_empty() => match AgentDatabase::connect_with_size(&url, 2).await
            {
                Ok(mdb) => Some(mdb),
                Err(err) => {
                    warn!(error = %err, "failed connecting migration URL; falling back to runtime pool for plugin migrations");
                    None
                }
            },
            _ => None,
        };
        let migrator_pool = migrator_db
            .as_ref()
            .map(|d| d.pool().clone())
            .unwrap_or_else(|| pool.clone());
        let migrator: Arc<dyn PluginDbMigrator> =
            Arc::new(PostgresPluginDbMigrator::new(migrator_pool));

        let tenant_id = DEFAULT_TENANT.to_string();
        let agent_name = profile.agent.name.clone();

        // Model router & admin.
        let real_factory: ModelClientFactory = Arc::new(model_from_settings);
        let echo_factory: ModelClientFactory =
            Arc::new(|_settings| Ok(Arc::new(EchoModel::new()) as Arc<dyn ModelClient>));

        let dynamic_model = if fake {
            None
        } else {
            Some(Arc::new(DynamicModelRouter::new(
                pool.clone(),
                profile.clone(),
                tenant_id.clone(),
                Some(secret_key.clone()),
                Arc::clone(&real_factory),
            )))
        };

        let model_router: Arc<dyn ModelRouter> = match &dynamic_model {
            Some(router) => Arc::clone(router) as Arc<dyn ModelRouter>,
            None => Arc::new(FakeModelRouter::new(&profile)),
        };

        let model_admin = Arc::new(ModelAdmin::new(
            pool.clone(),
            profile.clone(),
            tenant_id.clone(),
            Some(secret_key.clone()),
            if fake { echo_factory } else { real_factory },
            dynamic_model.clone(),
        ));

        // Agent runtime settings store + sync snapshot cache.
        let core_tools = core_tool_descriptors(&profile.agent.timezone);
        let settings_store = Arc::new(
            AgentSettingsStore::new(pool.clone(), profile.clone(), tenant_id.clone(), core_tools)
                .with_memory_description(MEMORY_TOOL_DESCRIPTION),
        );
        let settings = Arc::new(SharedSettings::new(settings_store).await);

        // Postgres storage components.
        let sessions = Arc::new(PostgresSessionStore::new(pool.clone(), agent_name.clone()));
        let tracer_model_fn: Arc<dyn Fn() -> String + Send + Sync> = match &dynamic_model {
            Some(router) => {
                let r = Arc::clone(router);
                Arc::new(move || r.model_name())
            }
            None => Arc::new(|| "echo".to_string()),
        };
        let tracer = Arc::new(PostgresTracer::with_model_fn(
            pool.clone(),
            agent_name.clone(),
            tracer_model_fn,
        ));
        let memory_backend = Arc::new(PostgresMemoryBackend::new(pool.clone()));
        let ingress = Arc::new(PostgresIngressStore::new(pool.clone()));
        let locks = PostgresSessionLocks::new(pool.clone());
        let case_store = PostgresCaseStore::new(pool.clone(), tenant_id.clone(), agent_name.clone());

        // LateChannelHost breaks PluginHost <-> ChannelHub initialization cycle.
        let late_channels = Arc::new(LateChannelHost::new());
        let services = Arc::new(ServiceHub::new());

        // PluginHost with the built-in pure-Rust plugins registered.
        let plugin_host = Arc::new(
            PluginHost::new(
                pool.clone(),
                tenant_id.clone(),
                agent_name.clone(),
                secret_key.clone(),
                home.root().to_path_buf(),
                env.clone(),
                Arc::clone(&model_router),
                Arc::clone(&late_channels) as Arc<dyn ChannelHost>,
                Arc::clone(&services),
                Some(migrator),
            )
            .with_builtins([
                Arc::new(plugins_auth_conn::WebPlugin::new()) as Arc<dyn agent_proto::AgentPlugin>,
                Arc::new(plugin_knowledge_admin::FullKnowledgePlugin::new()),
                Arc::new(plugins_care_jev::JevPlugin::new()),
                Arc::new(plugin_skills::SkillsPlugin),
                Arc::new(plugins_conv_skills::ConversationsPlugin::new()),
                Arc::new(plugins_care_jev::FollowUpPlugin::new()),
                Arc::new(plugins_auth_conn::ConnectorsPlugin::new()),
                Arc::new(plugins_auth_conn::ZaloToolsPlugin::new()),
                Arc::new(plugins_auth_conn::SocialToolsPlugin::new()),
                Arc::new(plugin_hub_tools::PlatformToolsPlugin::new()),
                Arc::new(plugins_roles::LeTanPlugin::new()),
                Arc::new(plugins_roles::DieuHanhPlugin::new()),
                Arc::new(plugin_delegation::DelegationPlugin::new()),
                Arc::new(plugins_roles::TruongNhomPlugin::new()),
            ]),
        );

        // CaseEngine wired to plugin_host + settings + advisory locks.
        let specs_provider: CaseSpecsProvider = {
            let host = Arc::clone(&plugin_host);
            Arc::new(move || host.case_specs())
        };
        let cases_config_provider: CasesConfigProvider = {
            let s = Arc::clone(&settings);
            Arc::new(move || s.current_sync().cases)
        };
        let tz_provider: TimezoneProvider = {
            let s = Arc::clone(&settings);
            Arc::new(move || {
                let tz_name = s.current_sync().profile.agent.timezone;
                Tz::from_str(&tz_name).unwrap_or(chrono_tz::UTC)
            })
        };
        let cases = Arc::new(CaseEngine::new(
            case_store.clone(),
            tenant_id.clone(),
            agent_name.clone(),
            specs_provider,
            cases_config_provider,
            tz_provider,
            None,
            Some(locks.clone()),
        ));
        plugin_host.use_cases(Arc::clone(&cases) as Arc<dyn CaseServicePort>);

        // Dynamic assembly adapters (cached by plugin_host.version() & settings.version()).
        let tools = Arc::new(DynamicToolExecutor::new(
            Arc::clone(&plugin_host),
            Arc::clone(&settings),
            Arc::clone(&memory_backend) as Arc<dyn MemoryBackend>,
            Arc::clone(&cases),
            env.clone(),
        ));
        let prompt = Arc::new(DynamicPromptEngine::new(
            Arc::clone(&plugin_host),
            Arc::clone(&settings),
            Arc::clone(&memory_backend) as Arc<dyn MemoryBackend>,
        ));
        let hooks = Arc::new(DynamicHookPipeline::new(
            Arc::clone(&plugin_host),
            Arc::clone(&settings),
            env.clone(),
        ));
        let compactor = Arc::new(DynamicCompactor::new(
            Arc::clone(&plugin_host),
            Arc::clone(&settings),
            dynamic_model.clone(),
        ));
        let guard_scanner: Arc<dyn GuardScannerPort> = Arc::new(GuardScanner::from_env(
            env.iter().map(|(k, v)| (k.as_str(), v.as_str())),
        ));

        // TurnRunner.
        let turn_runner = Arc::new(
            TurnRunner::new(
                Arc::clone(&sessions) as Arc<dyn SessionStore>,
                Arc::clone(&model_router),
                Arc::clone(&tools) as Arc<dyn agent_proto::ToolExecutorPort>,
                Arc::clone(&prompt) as Arc<dyn agent_proto::PromptEngine>,
            )
            .with_hooks(Arc::clone(&hooks) as Arc<dyn agent_proto::HookPipelinePort>)
            .with_compactor(Arc::clone(&compactor) as Arc<dyn agent_proto::ContextCompactor>)
            .with_memory(Arc::clone(&memory_backend) as Arc<dyn MemoryBackend>)
            .with_guard_scanner(guard_scanner)
            .with_tracer(Arc::clone(&tracer) as Arc<dyn Tracer>)
            .with_services(Arc::clone(&services)),
        );

        // Bảng nhân sự hợp lệ gần nhất; `None` cho tới khi `start()` kiểm xong lần đầu.
        let last_roles: Arc<RwLock<Option<Arc<RoleTable>>>> = Arc::new(RwLock::new(None));

        // LiveAgent snapshot rebuilt whenever plugin_host or settings version advances.
        let live = {
            let s = Arc::clone(&settings);
            let h = Arc::clone(&plugin_host);
            let t = Arc::clone(&tools);
            let p = Arc::clone(&prompt);
            let lr = Arc::clone(&last_roles);
            let builder = Arc::new(move || {
                let effective = s.current_sync();
                let contributions = h.contributions();
                // Sau khi đã chạy mà bảng sai: giữ bảng hợp lệ gần nhất (danh sách cho phép chỉ thu hẹp,
                // rơi về "không nhân sự" sẽ mở hết công cụ). Trước `start()` chưa cảnh báo.
                let roles = match role_table(&h, &t, &s) {
                    Ok(table) => {
                        let table = Arc::new(table);
                        if let Ok(mut g) = lr.write() {
                            *g = Some(Arc::clone(&table));
                        }
                        Some(table)
                    }
                    Err(err) => {
                        let last = lr.read().ok().and_then(|g| g.clone());
                        if last.is_some() {
                            warn!(error = %err, "bảng nhân sự sai sau khi bật/tắt plugin; giữ bảng hợp lệ gần nhất");
                        }
                        last
                    }
                };
                let mut prompt_env = effective.profile.prompt_env();
                prompt_env.tool_names = t.tool_names();
                let section_names = p.effective_section_names();
                let mut loop_config = effective.profile.loop_config(None);
                // DynamicModelRouter applies the configured default reasoning effort per call.
                loop_config.reasoning = None;
                LiveAgentSnapshot {
                    agent_name: effective.profile.agent.name.clone(),
                    timezone: effective.profile.agent.timezone.clone(),
                    failure_reply: effective.profile.agent.failure_reply.clone(),
                    env: prompt_env,
                    section_names,
                    loop_config,
                    // DynamicToolExecutor already reflects enabled/disabled tools.
                    allowed_tools: None,
                    turn_graph: contributions.turn_graph,
                    budget: effective.budget,
                    roles,
                }
            });

            let h_ver = Arc::clone(&plugin_host);
            let s_ver = Arc::clone(&settings);
            let version_source = Arc::new(move || {
                let pv = h_ver.version();
                let sv = s_ver.version();
                ((pv & 0xffff_ffff) << 32 | (sv & 0xffff_ffff)) as i64
            });

            LiveAgent::with_builder(builder, Some(version_source))
        };
        plugin_host
            .services()
            .provide_role_directory(Arc::new(LiveRoleDirectory(live.clone())));

        // PluginManager with installer pointing to `<home>/installed`.
        let roots_profile = profile.clone();
        let roots_path = profile_path.to_path_buf();
        let roots_home = home.clone();
        let roots_fn: PluginRootsFn = Arc::new(move || {
            plugin_roots_for(&roots_profile, Some(&roots_path), &roots_home)
        });
        let plugin_state_store = PostgresPluginStateStore::new(pool.clone(), agent_name.clone());
        let installer = PluginInstaller::new(home.installed_dir());
        let live_for_change = live.clone();
        let plugin_manager = Arc::new(
            PluginManager::new(
                Arc::clone(&plugin_host),
                plugin_state_store,
                profile.clone(),
                roots_fn,
                tenant_id.clone(),
                Some(secret_key),
                Some(installer),
                None,
            )
            .with_on_change(Arc::new(move || {
                live_for_change.rebuild();
            })),
        );

        // Dispatcher with before_turn refresh & H6 TokenBudget check.
        let before_turn: BeforeTurnHook = {
            let pm = Arc::clone(&plugin_manager);
            let st = Arc::clone(&settings);
            Arc::new(move || {
                let pm = Arc::clone(&pm);
                let st = Arc::clone(&st);
                Box::pin(async move {
                    let _ = pm.refresh(false).await?;
                    let _ = st.refresh(false).await?;
                    Ok(())
                })
            })
        };

        let over_budget: OverBudgetHook = {
            let st = Arc::clone(&settings);
            let tr = Arc::clone(&tracer);
            Arc::new(move |tid: String, sid: String| {
                let st = Arc::clone(&st);
                let tr = Arc::clone(&tr);
                Box::pin(async move {
                    let effective = st.current_sync();
                    let since = local_day_start(&effective.profile.agent.timezone, Utc::now());
                    let (session_used, total_used) = tr.used_since(&tid, &sid, since).await?;
                    Ok(check_token_budget(effective.budget, session_used, total_used))
                })
            })
        };

        // Trước `start()`, nên plugin nào cũng thấy cổng này lúc đăng ký.
        plugin_host
            .services()
            .provide_token_meter(Arc::new(HarnessTokenMeter {
                tenant_id: tenant_id.clone(),
                settings: Arc::clone(&settings),
                over_budget: Arc::clone(&over_budget),
                tracer: Arc::clone(&tracer),
            }));

        // Cổng giao việc giữa các nhân sự; cũng trước `start()`, để plugin thấy lúc đăng ký.
        plugin_host
            .services()
            .provide_role_delegator(Arc::new(NestedTurnDelegator::new(
                live.clone(),
                Arc::clone(&turn_runner) as Arc<dyn TurnRunnerPort>,
                Arc::clone(&sessions),
                Arc::clone(&over_budget),
                Arc::clone(&tracer) as Arc<dyn Tracer>,
            )));

        let dispatch_settings = DispatchSettings::from_profile(&profile, tenant_id.clone());
        let dispatcher = Dispatcher::builder(
            live.clone(),
            Arc::clone(&turn_runner) as Arc<dyn TurnRunnerPort>,
            Arc::clone(&sessions) as Arc<dyn SessionStore>,
            Arc::clone(&ingress) as Arc<dyn agent_proto::IngressStorePort>,
        )
        .settings(dispatch_settings)
        .postgres_ingress(Arc::clone(&ingress))
        .postgres_locks(locks.clone())
        .sessions(Arc::clone(&sessions))
        .token_usage(Arc::clone(&tracer) as Arc<dyn TokenUsagePort>)
        .steer_runner(Arc::clone(&turn_runner))
        .before_turn(before_turn)
        .over_budget(over_budget)
        .build();

        // Proactive outbox & chat history reader wired into PluginHost and CaseEngine.
        let proactive = Arc::new(ProactiveService::new(dispatcher.clone()));
        plugin_host.use_proactive(Arc::clone(&proactive) as Arc<dyn ProactiveSender>);
        plugin_host.use_history(Arc::new(dispatcher.clone()) as Arc<dyn ChatHistoryReader>);

        let disp_for_cases = dispatcher.clone();
        cases.attach_fn(
            Arc::clone(&proactive) as Arc<dyn ProactiveSender>,
            move |channel, conversation_id| {
                let d = disp_for_cases.clone();
                async move { d.session_for(&channel, &conversation_id).await }
            },
        );

        // ChannelHub wired to plugin_host channels/observers, refresh hook, and case engine heard hook.
        let channels_provider: ChannelsProvider = {
            let host = Arc::clone(&plugin_host);
            Arc::new(move || {
                let mut owners: HashMap<String, String> = HashMap::new();
                for status in host.status() {
                    if status.enabled {
                        for ch_name in status.channels {
                            owners.insert(ch_name, status.name.clone());
                        }
                    }
                }
                host.contributions()
                    .channels
                    .into_iter()
                    .map(|adapter: Arc<dyn ChannelAdapter>| {
                        let owner = owners
                            .get(adapter.name())
                            .cloned()
                            .unwrap_or_else(|| "plugin".to_string());
                        (owner, adapter)
                    })
                    .collect()
            })
        };

        let observers_provider: ObserversProvider = {
            let host = Arc::clone(&plugin_host);
            Arc::new(move || host.contributions().observers)
        };

        let refresh_hook: RefreshHook = {
            let pm = Arc::clone(&plugin_manager);
            let st = Arc::clone(&settings);
            Arc::new(move || {
                let pm = Arc::clone(&pm);
                let st = Arc::clone(&st);
                Box::pin(async move {
                    let _ = pm.refresh(false).await?;
                    let _ = st.refresh(false).await?;
                    Ok(())
                })
            })
        };

        let heard_hook: HeardHook = {
            let ce = Arc::clone(&cases);
            Arc::new(move |msg: InboundMessage| {
                let ce = Arc::clone(&ce);
                Box::pin(async move { ce.on_inbound(&msg).await })
            })
        };

        let channel_hub = Arc::new(
            ChannelHub::builder(dispatcher.clone())
                .settings(DeliverySettings::paced())
                .channels_provider(channels_provider)
                .observers_provider(observers_provider)
                .refresh_hook(refresh_hook)
                .heard_hook(heard_hook)
                .services(services)
                .build()?,
        );

        // Attach ChannelHub to LateChannelHost BEFORE plugin_manager.start()!
        late_channels.attach(Arc::clone(&channel_hub));

        let activity = Activity::new(
            Some(pool),
            tenant_id.clone(),
            agent_name,
            profile.agent.timezone.clone(),
        )
        .with_tracker(dispatcher.tracker().clone());

        Ok(Self {
            profile,
            db,
            migrator_db,
            tenant_id,
            fake,
            dynamic_model,
            model_router,
            model_admin,
            settings,
            sessions,
            tracer,
            memory_backend,
            locks,
            cases,
            plugin_host,
            plugin_manager,
            tools,
            prompt,
            compactor,
            turn_runner,
            live,
            dispatcher,
            channel_hub,
            activity,
            last_roles,
        })
    }

    /// Loads stored plugin state and runtime agent settings, then rebuilds the live snapshot.
    pub async fn start(&self) -> anyhow::Result<()> {
        self.plugin_manager.start().await?;
        self.settings.start().await?;
        // Bảng nhân sự sai thì agent không khởi động (luật 1–8 của hợp đồng nhân sự).
        let table = role_table(&self.plugin_host, &self.tools, &self.settings)
            .map_err(|err| anyhow::anyhow!("bảng nhân sự không hợp lệ: {err}"))?;
        if let Ok(mut g) = self.last_roles.write() {
            *g = Some(Arc::new(table));
        }
        // H9: mô tả công cụ quá trần chỉ cảnh báo, một lần lúc khởi động.
        for spec in self.tools.known_tool_specs() {
            let chars = spec.description_chars();
            if chars > MAX_TOOL_DESCRIPTION_CHARS {
                warn!(
                    tool = %spec.name,
                    chars,
                    max = MAX_TOOL_DESCRIPTION_CHARS,
                    "mô tả công cụ vượt trần; rút ngắn (H9)"
                );
            }
        }
        self.live.rebuild();
        Ok(())
    }

    /// Refreshes plugin state and agent settings (throttled by their refresh intervals).
    pub async fn refresh(&self) -> anyhow::Result<()> {
        let _ = self.plugin_manager.refresh(false).await?;
        let _ = self.settings.refresh(false).await?;
        Ok(())
    }

    /// Gracefully drains turns, stops channel adapters and plugin jobs, and closes DB pools.
    pub async fn close(&self) {
        self.dispatcher
            .close(Duration::from_secs_f64(DISPATCHER_CLOSE_GRACE_S))
            .await;
        self.channel_hub
            .close(Duration::from_secs_f64(CLOSE_GRACE_S))
            .await;
        self.plugin_manager.close().await;
        self.db.close().await;
        if let Some(ref mdb) = self.migrator_db {
            mdb.close().await;
        }
    }
}
