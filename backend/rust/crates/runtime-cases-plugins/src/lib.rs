//! Runtime case engine, plugin manifest/installer, zero-Python dynamic plugin host
//! (`builtin` + `declarative` + `exec`), plugin state/config/job manager, and plugin UI server.

pub use agent_proto::*;

pub mod case_engine;
pub mod dynamic;
pub mod host;
pub mod installer;
pub mod manifest;
pub mod manager;
pub mod ui;

pub use case_engine::{
    case_to_json, BoxSessionFuture, CaseEngine, CaseEngineSettings, CaseSpecsProvider,
    CasesConfigProvider, ClockFn, FnSessionResolver, SessionResolver, TimezoneProvider, TryOutcome,
    CASE_LOCK_NAME, DEFAULT_ERROR_RETRY_SECS, DEFAULT_MAX_NODES_PER_PASS, DEFAULT_PER_PASS,
    DEFAULT_TICK_S, MOVED_ON, NO_CASE, TRY_PREFIX,
};
pub use dynamic::{load_exec_plugin, resolve_runtime, DeclarativePlugin, ExecClient, ResolvedRuntime};
pub use host::{
    Contributions, JobManager, JobSettings, JobStatus, PluginHost, PluginStatus, RouteKind,
    MAX_JOB_ERROR_CHARS, OBSERVER_TIMEOUT_S, RESERVED_CHANNELS,
};
pub use installer::{
    remove_tree, PluginInstaller, Staged, GIT_TIMEOUT_S, MAX_FILES, MAX_UNPACKED_BYTES,
    MAX_ZIP_BYTES, OUTPUT_TAIL_CHARS,
};
pub use manager::{
    strip_plugin_prefix, OnChangeFn, PluginManager, PluginRootsFn, MAX_ERROR_CHARS,
    MAX_STRING_SETTING, NO_SECRET_KEY_MSG, REFRESH_S,
};
pub use manifest::{
    check_relative, discover, read_manifest, ConfigEntry, ConfigField, ConfigFieldType,
    DeclarativeSectionSpec, DeclarativeToolSpec, Discovery, ExecSpec, MigrationsSpec, PluginError,
    PluginErrorKind, PluginManifest, PluginOrigin, PluginRuntime, PluginSource, SectionScope,
    UiSpec, DEFAULT_MAX_BODY_KB, MAX_BODY_KB_LIMIT, PLUGIN_API, RESERVED_PREFIXES, TOML_MANIFEST,
    YAML_MANIFESTS,
};
pub use ui::{
    content_type_for, inside, PluginUi, UiDescriptors, UiPluginDescriptor, CONTENT_TYPES, UI_PREFIX,
};
