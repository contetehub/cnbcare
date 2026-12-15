//! Zero-Python dynamic plugin runtimes for `/data/installed` plugins:
//!
//! 1. `runtime = "declarative"` (`DeclarativePlugin`):
//!    - Registers HTTP tools declared in `[[tools]]`, strictly enforcing Law L6 SSRF protection
//!      through `core_llm_tools::tools::builtin::netguard` (public IP checks, DNS pinning,
//!      manual redirect hop validation, `.no_proxy()`, bounded streaming response body).
//!    - Registers static prompt sections declared in `[[sections]]` (`session`, `turn`, `step`).
//!    - Works seamlessly with `[migrations]` / `[database]` and `[ui]`.
//!
//! 2. `runtime = "exec"` (`ExecPlugin`):
//!    - Spawns a child process inside the plugin folder communicating via line-delimited
//!      JSON-RPC 2.0 over `stdin`/`stdout` (`register`, `call_tool`, `handle_http`).
//!    - Cleanly kills the child process when the plugin is disabled or dropped.
//!
//! 3. Legacy Python-only plugins (`__init__.py` without builtin/declarative/exec):
//!    - Rejected gracefully with [`PluginErrorKind::PythonRemoved`] without crashing the agent.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use agent_proto::{
    AgentPlugin, PluginBundle, PluginContext, PromptEnv, SessionData, SessionSectionProvider,
    StepInfo, StepSectionProvider, ToolContext, ToolHandler, ToolNetwork, ToolOutput, ToolSpecMeta,
    TurnInfo, TurnSectionProvider,
};
use anyhow::{anyhow, bail};
use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::extract::{OriginalUri, Request};
use axum::http::{HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use core_llm_tools::tools::builtin::netguard::{
    is_public_ipv4, is_public_ipv6, public_address, FetchError, SystemDnsResolver,
    MAX_REDIRECTS, NETGUARD_ACCEPT, NETGUARD_ACCEPT_LANGUAGE, NETGUARD_USER_AGENT,
    REDIRECT_STATUSES,
};
use futures::StreamExt;
use regex::Regex;
use reqwest::header::{
    HeaderMap as ReqHeaderMap, HeaderName as ReqHeaderName, HeaderValue as ReqHeaderValue, ACCEPT,
    ACCEPT_ENCODING, ACCEPT_LANGUAGE, USER_AGENT,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use tracing::warn;
use url::{Host, Url};

use crate::manifest::{
    DeclarativeSectionSpec, DeclarativeToolSpec, ExecSpec, PluginError, PluginRuntime,
    PluginSource, SectionScope,
};

const MAX_EXEC_HTTP_BODY_BYTES: usize = 2 * 1024 * 1024;
const MAX_EXEC_RPC_LINE_BYTES: usize = 4 * 1024 * 1024;

fn placeholder_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{\{\s*([A-Za-z0-9_.-]+)\s*\}\}").expect("valid regex"))
}

/// Resolved runtime mechanism for a discovered plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedRuntime {
    Builtin,
    Declarative,
    Exec,
}

/// Resolves which zero-Python runtime should load `source`, returning
/// [`PluginErrorKind::PythonRemoved`] if the plugin is a legacy Python-only plugin.
pub fn resolve_runtime(
    source: &PluginSource,
    has_builtin: bool,
) -> Result<ResolvedRuntime, PluginError> {
    let manifest = &source.manifest;
    match manifest.runtime {
        Some(PluginRuntime::Builtin) => {
            if has_builtin {
                Ok(ResolvedRuntime::Builtin)
            } else {
                Err(PluginError::load(
                    source.name(),
                    "manifest specifies runtime = \"builtin\", but no Rust builtin plugin is registered with this name",
                ))
            }
        }
        Some(PluginRuntime::Exec) => {
            if manifest.exec.is_none() {
                return Err(PluginError::invalid_manifest(
                    source.name(),
                    "runtime = \"exec\" requires an [exec] section",
                ));
            }
            Ok(ResolvedRuntime::Exec)
        }
        Some(PluginRuntime::Declarative) => Ok(ResolvedRuntime::Declarative),
        None => {
            if has_builtin {
                return Ok(ResolvedRuntime::Builtin);
            }
            if manifest.exec.is_some() {
                return Ok(ResolvedRuntime::Exec);
            }
            let has_declarative_assets = !manifest.tools.is_empty()
                || !manifest.sections.is_empty()
                || (!source.has_legacy_python_entry()
                    && (manifest.ui.is_some() || manifest.migrations.is_some()));
            if has_declarative_assets {
                return Ok(ResolvedRuntime::Declarative);
            }
            if source.has_legacy_python_entry() || manifest.entry.ends_with(".py") {
                return Err(PluginError::python_removed(source.name()));
            }
            Ok(ResolvedRuntime::Declarative)
        }
    }
}

// ============================================================================
// Static Prompt Section Provider (shared by Declarative & Exec runtimes)
// ============================================================================

struct StaticSection {
    name: String,
    content: String,
}

impl SessionSectionProvider for StaticSection {
    fn name(&self) -> &str {
        &self.name
    }

    fn render(&self, _env: &PromptEnv, _data: &SessionData) -> Option<String> {
        if self.content.trim().is_empty() {
            None
        } else {
            Some(self.content.clone())
        }
    }
}

impl TurnSectionProvider for StaticSection {
    fn name(&self) -> &str {
        &self.name
    }

    fn render(&self, _env: &PromptEnv, _turn: &TurnInfo) -> Option<String> {
        if self.content.trim().is_empty() {
            None
        } else {
            Some(self.content.clone())
        }
    }
}

impl StepSectionProvider for StaticSection {
    fn name(&self) -> &str {
        &self.name
    }

    fn render(&self, _env: &PromptEnv, _turn: &TurnInfo, _step: &StepInfo) -> Option<String> {
        if self.content.trim().is_empty() {
            None
        } else {
            Some(self.content.clone())
        }
    }
}

fn push_static_section(
    bundle: &mut PluginBundle,
    spec: &DeclarativeSectionSpec,
    config: &Map<String, Value>,
    env_secrets: &BTreeMap<String, String>,
) {
    let rendered = interpolate_template(&spec.content, &Map::new(), config, env_secrets);
    let section = Arc::new(StaticSection {
        name: spec.name.clone(),
        content: rendered,
    });
    match spec.scope {
        SectionScope::Session => bundle.session_sections.push(section),
        SectionScope::Turn => bundle.turn_sections.push(section),
        SectionScope::Step => bundle.step_sections.push(section),
    }
}

// ============================================================================
// Declarative Plugin Runtime (`runtime = "declarative"`)
// ============================================================================

pub struct DeclarativePlugin {
    source: PluginSource,
}

impl DeclarativePlugin {
    pub fn from_source(source: PluginSource) -> Self {
        Self { source }
    }
}

#[async_trait]
impl AgentPlugin for DeclarativePlugin {
    fn name(&self) -> &str {
        self.source.name()
    }

    async fn register(&self, ctx: PluginContext) -> anyhow::Result<PluginBundle> {
        let mut bundle = PluginBundle::default();
        for tool in &self.source.manifest.tools {
            let handler = DeclarativeHttpTool::new(
                tool.clone(),
                ctx.config.clone(),
                ctx.env_secrets.clone(),
            );
            bundle.tools.push(Arc::new(handler));
        }
        for section in &self.source.manifest.sections {
            push_static_section(&mut bundle, section, &ctx.config, &ctx.env_secrets);
        }
        Ok(bundle)
    }
}

struct DeclarativeHttpTool {
    decl: DeclarativeToolSpec,
    meta: ToolSpecMeta,
    config: Map<String, Value>,
    env_secrets: BTreeMap<String, String>,
}

impl DeclarativeHttpTool {
    fn new(
        decl: DeclarativeToolSpec,
        config: Map<String, Value>,
        env_secrets: BTreeMap<String, String>,
    ) -> Self {
        let meta = ToolSpecMeta {
            name: decl.name.clone(),
            description: decl.description.clone(),
            parameters: decl.parameters.clone(),
            timeout_s: decl.timeout_s,
            max_result_chars: decl.max_result_chars,
            read_only: decl.is_read_only(),
            prompt_args: Vec::new(),
            network: ToolNetwork::Internet,
        };
        Self {
            decl,
            meta,
            config,
            env_secrets,
        }
    }
}

#[async_trait]
impl ToolHandler for DeclarativeHttpTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.meta
    }

    async fn call(&self, args: Value, _ctx: &ToolContext) -> ToolOutput {
        let arg_map = match args {
            Value::Object(map) => map,
            Value::Null => Map::new(),
            _ => return ToolOutput::err("tool arguments must be a JSON object"),
        };

        let mut url_str =
            interpolate_template(&self.decl.url, &arg_map, &self.config, &self.env_secrets);
        if !self.decl.query.is_empty() {
            match Url::parse(&url_str) {
                Ok(mut parsed) => {
                    {
                        let mut pairs = parsed.query_pairs_mut();
                        for (k, v) in &self.decl.query {
                            let val =
                                interpolate_template(v, &arg_map, &self.config, &self.env_secrets);
                            pairs.append_pair(k, &val);
                        }
                    }
                    url_str = parsed.to_string();
                }
                Err(_) => return ToolOutput::err("declarative tool produced an invalid URL"),
            }
        }

        let mut headers = ReqHeaderMap::new();
        headers.insert(USER_AGENT, ReqHeaderValue::from_static(NETGUARD_USER_AGENT));
        headers.insert(ACCEPT, ReqHeaderValue::from_static(NETGUARD_ACCEPT));
        headers.insert(
            ACCEPT_LANGUAGE,
            ReqHeaderValue::from_static(NETGUARD_ACCEPT_LANGUAGE),
        );
        headers.insert(ACCEPT_ENCODING, ReqHeaderValue::from_static("identity"));

        for (k, v) in &self.decl.headers {
            let rendered = interpolate_template(v, &arg_map, &self.config, &self.env_secrets);
            let Ok(name) = ReqHeaderName::from_bytes(k.as_bytes()) else {
                return ToolOutput::err(format!("invalid header name {k:?}"));
            };
            let Ok(val) = ReqHeaderValue::from_str(&rendered) else {
                return ToolOutput::err(format!("invalid header value for {k:?}"));
            };
            headers.insert(name, val);
        }

        let body_json = self
            .decl
            .body
            .as_ref()
            .map(|tpl| interpolate_json(tpl, &arg_map, &self.config, &self.env_secrets));

        let method = match reqwest::Method::from_bytes(self.decl.method.to_ascii_uppercase().as_bytes()) {
            Ok(m) => m,
            Err(_) => return ToolOutput::err(format!("invalid HTTP method {}", self.decl.method)),
        };

        match netguard_http_request(
            &url_str,
            method,
            headers,
            body_json,
            self.decl.timeout_s,
            self.decl.max_bytes,
            MAX_REDIRECTS,
        )
        .await
        {
            Ok((status, body_bytes, truncated)) => {
                let raw_text = String::from_utf8_lossy(&body_bytes).into_owned();
                let extracted = if let Some(ref path) = self.decl.response_path {
                    extract_json_path(&raw_text, path).unwrap_or(raw_text)
                } else {
                    raw_text
                };
                let mut text = truncate_chars(&extracted, self.decl.max_result_chars);
                if truncated {
                    text.push_str("\n[response truncated]");
                }
                if (200..300).contains(&status) {
                    ToolOutput::ok(text).with_detail(json!({ "status": status }))
                } else {
                    ToolOutput::err(format!("HTTP {status}: {text}"))
                        .with_detail(json!({ "status": status }))
                }
            }
            Err(err) => ToolOutput::err(err.message)
                .with_detail(json!({ "error_kind": err.kind.as_str() })),
        }
    }
}

/// Law L6 SSRF-safe multi-method HTTP requester powered by `core_llm_tools::netguard`.
/// Validates scheme (`http`/`https`), enforces public IP checks, resolves DNS and pins the
/// verified `SocketAddr` BEFORE connecting, disables proxies, validates every redirect hop
/// manually, rejects compressed bodies, caps streamed bytes, and enforces a single deadline.
async fn netguard_http_request(
    start_url: &str,
    initial_method: reqwest::Method,
    headers: ReqHeaderMap,
    body_json: Option<Value>,
    timeout_s: f64,
    max_bytes: usize,
    max_redirects: usize,
) -> Result<(u16, Vec<u8>, bool), FetchError> {
    let total_timeout = Duration::from_secs_f64(timeout_s.max(0.1));
    tokio::time::timeout(
        total_timeout,
        follow_hops_l6(
            start_url,
            initial_method,
            headers,
            body_json,
            total_timeout,
            max_bytes,
            max_redirects,
        ),
    )
    .await
    .map_err(|_| FetchError::timeout("the request took too long"))?
}

async fn follow_hops_l6(
    start_url: &str,
    initial_method: reqwest::Method,
    headers: ReqHeaderMap,
    body_json: Option<Value>,
    per_req_timeout: Duration,
    max_bytes: usize,
    max_redirects: usize,
) -> Result<(u16, Vec<u8>, bool), FetchError> {
    let mut current = start_url.to_string();
    let mut method = initial_method;
    let mut current_body = body_json;
    let resolver = SystemDnsResolver;

    for _hop in 0..=max_redirects {
        let parsed = Url::parse(&current).map_err(|_| FetchError::scheme("not a valid URL"))?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
            return Err(FetchError::scheme(
                "only http and https addresses can be fetched",
            ));
        }
        let port = parsed
            .port_or_known_default()
            .ok_or_else(|| FetchError::scheme("only http and https addresses can be fetched"))?;

        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .default_headers(headers.clone())
            .timeout(per_req_timeout);

        match parsed.host() {
            Some(Host::Ipv4(v4)) => {
                if !is_public_ipv4(v4) {
                    return Err(FetchError::blocked(format!(
                        "{v4} does not lead to a public address"
                    )));
                }
            }
            Some(Host::Ipv6(v6)) => {
                if !is_public_ipv6(v6) {
                    return Err(FetchError::blocked(format!(
                        "{v6} does not lead to a public address"
                    )));
                }
            }
            Some(Host::Domain(domain)) => {
                let ip = public_address(domain, port, &resolver).await?;
                builder = builder.resolve(domain, SocketAddr::new(ip, port));
            }
            None => {
                return Err(FetchError::scheme(
                    "only http and https addresses can be fetched",
                ));
            }
        }

        let client = builder
            .build()
            .map_err(|err| FetchError::network(format!("failed to build HTTP client: {err}")))?;

        let mut req = client.request(method.clone(), parsed.clone());
        if let Some(ref payload) = current_body {
            req = req.json(payload);
        }

        let response = req.send().await.map_err(|err| {
            if err.is_timeout() {
                FetchError::timeout("the site did not answer in time")
            } else {
                FetchError::network(format!("the request failed ({err})"))
            }
        })?;

        let status = response.status().as_u16();
        if REDIRECT_STATUSES.contains(&status) {
            if let Some(loc_hdr) = response.headers().get(reqwest::header::LOCATION) {
                let loc = loc_hdr
                    .to_str()
                    .map_err(|_| FetchError::network("invalid redirect Location header"))?;
                let next = parsed
                    .join(loc)
                    .map_err(|_| FetchError::scheme("not a valid redirect URL"))?;
                current = next.to_string();
                if matches!(status, 301 | 302 | 303) {
                    method = reqwest::Method::GET;
                    current_body = None;
                }
                continue;
            }
        }

        let encoding = response
            .headers()
            .get(reqwest::header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !encoding.is_empty() && encoding != "identity" {
            return Err(FetchError::network(format!(
                "the site sent a compressed body ({encoding})"
            )));
        }

        let mut out = Vec::new();
        let mut truncated = false;
        let mut stream = response.bytes_stream();
        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res.map_err(|err| {
                if err.is_timeout() {
                    FetchError::timeout("the site did not answer in time")
                } else {
                    FetchError::network(format!("failed reading response body ({err})"))
                }
            })?;
            let room = max_bytes.saturating_sub(out.len());
            if chunk.len() > room {
                out.extend_from_slice(&chunk[..room]);
                truncated = true;
                break;
            }
            out.extend_from_slice(&chunk);
        }
        return Ok((status, out, truncated));
    }

    Err(FetchError::redirects(format!(
        "more than {max_redirects} redirects"
    )))
}

fn interpolate_template(
    template: &str,
    args: &Map<String, Value>,
    config: &Map<String, Value>,
    env_secrets: &BTreeMap<String, String>,
) -> String {
    placeholder_re()
        .replace_all(template, |caps: &regex::Captures<'_>| {
            let key = &caps[1];
            if let Some(cfg_key) = key.strip_prefix("config.") {
                return config.get(cfg_key).map(value_to_string).unwrap_or_default();
            }
            if let Some(env_key) = key.strip_prefix("env.") {
                return env_secrets.get(env_key).cloned().unwrap_or_default();
            }
            if let Some(arg_key) = key.strip_prefix("args.") {
                return args.get(arg_key).map(value_to_string).unwrap_or_default();
            }
            args.get(key).map(value_to_string).unwrap_or_default()
        })
        .into_owned()
}

fn interpolate_json(
    value: &Value,
    args: &Map<String, Value>,
    config: &Map<String, Value>,
    env_secrets: &BTreeMap<String, String>,
) -> Value {
    match value {
        Value::String(s) => Value::String(interpolate_template(s, args, config, env_secrets)),
        Value::Array(arr) => Value::Array(
            arr.iter()
                .map(|item| interpolate_json(item, args, config, env_secrets))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), interpolate_json(v, args, config, env_secrets));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn value_to_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn extract_json_path(raw: &str, path: &str) -> Option<String> {
    let mut current: Value = serde_json::from_str(raw).ok()?;
    for seg in path.split('.').filter(|s| !s.is_empty()) {
        current = match current {
            Value::Object(mut map) => map.remove(seg)?,
            Value::Array(mut arr) => {
                let idx: usize = seg.parse().ok()?;
                if idx < arr.len() {
                    arr.swap_remove(idx)
                } else {
                    return None;
                }
            }
            _ => return None,
        };
    }
    Some(match current {
        Value::String(s) => s,
        other => serde_json::to_string_pretty(&other).unwrap_or_else(|_| other.to_string()),
    })
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    text.chars().take(max_chars).collect()
}

// ============================================================================
// Exec Subprocess Plugin Runtime (`runtime = "exec"`)
// ============================================================================

struct ExecIo {
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

/// Shared JSON-RPC client for a running `runtime = "exec"` plugin subprocess.
#[derive(Clone)]
pub struct ExecClient {
    plugin: String,
    io: Arc<Mutex<ExecIo>>,
    child: Arc<Mutex<Option<Child>>>,
    default_timeout_s: f64,
}

impl ExecClient {
    async fn spawn(
        plugin: &str,
        folder: &Path,
        spec: &ExecSpec,
        ctx: &PluginContext,
    ) -> anyhow::Result<Self> {
        let program = resolve_exec_command(folder, &spec.command);
        let cwd = match &spec.cwd {
            Some(rel) => folder.join(rel),
            None => folder.to_path_buf(),
        };

        let mut cmd = Command::new(&program);
        cmd.args(&spec.args)
            .current_dir(&cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .env("AGENT_PLUGIN_NAME", plugin)
            .env("AGENT_TENANT_ID", &ctx.tenant_id)
            .env("AGENT_NAME", &ctx.agent_name)
            .env("AGENT_PLUGIN_DATA_DIR", &ctx.data_dir);

        if let Some(ref self_url) = ctx.self_url {
            cmd.env("AGENT_SELF_URL", self_url);
        }
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        for (k, v) in &ctx.env_secrets {
            cmd.env(k, v);
        }

        let mut child = cmd
            .spawn()
            .map_err(|err| anyhow!("plugin {plugin}: failed to spawn {}: {err}", program.display()))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("plugin {plugin}: child stdin unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("plugin {plugin}: child stdout unavailable"))?;

        if let Some(stderr) = child.stderr.take() {
            let plugin_name = plugin.to_string();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    if !line.trim().is_empty() {
                        warn!(plugin = %plugin_name, stderr = %line, "exec plugin stderr");
                    }
                }
            });
        }

        Ok(Self {
            plugin: plugin.to_string(),
            io: Arc::new(Mutex::new(ExecIo {
                stdin,
                stdout: BufReader::new(stdout),
                next_id: 1,
            })),
            child: Arc::new(Mutex::new(Some(child))),
            default_timeout_s: spec.timeout_s,
        })
    }

    /// Sends one line-delimited JSON-RPC 2.0 request and awaits the matching response line.
    pub async fn rpc(
        &self,
        method: &str,
        params: Value,
        timeout_s: Option<f64>,
    ) -> anyhow::Result<Value> {
        let timeout = Duration::from_secs_f64(timeout_s.unwrap_or(self.default_timeout_s).max(0.5));
        let fut = async {
            let mut io = self.io.lock().await;
            let id = io.next_id;
            io.next_id += 1;

            let req = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": params,
            });
            let mut line = serde_json::to_string(&req)?;
            line.push('\n');
            io.stdin.write_all(line.as_bytes()).await?;
            io.stdin.flush().await?;

            let mut resp_line = String::new();
            let n = io.stdout.read_line(&mut resp_line).await?;
            if n == 0 {
                bail!("plugin {}: exec process closed stdout unexpectedly", self.plugin);
            }
            if resp_line.len() > MAX_EXEC_RPC_LINE_BYTES {
                bail!(
                    "plugin {}: exec RPC response exceeded {MAX_EXEC_RPC_LINE_BYTES} bytes",
                    self.plugin
                );
            }
            let parsed: Value = serde_json::from_str(resp_line.trim()).map_err(|err| {
                anyhow!("plugin {}: invalid JSON-RPC response: {err}", self.plugin)
            })?;
            if let Some(err_obj) = parsed.get("error").filter(|v| !v.is_null()) {
                let msg = err_obj
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("exec plugin RPC error");
                bail!("{msg}");
            }
            Ok(parsed.get("result").cloned().unwrap_or(Value::Null))
        };

        tokio::time::timeout(timeout, fut)
            .await
            .map_err(|_| anyhow!("plugin {}: exec RPC {method:?} timed out", self.plugin))?
    }

    /// Terminates the underlying child process cleanly.
    pub async fn shutdown(&self) {
        let mut guard = self.child.lock().await;
        if let Some(mut child) = guard.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }
}

fn resolve_exec_command(folder: &Path, command: &str) -> PathBuf {
    let trimmed = command.trim();
    if trimmed.contains('/') || trimmed.contains('\\') {
        let normalized = trimmed.replace('\\', "/");
        let rel = normalized.strip_prefix("./").unwrap_or(&normalized);
        folder.join(rel)
    } else {
        let local = folder.join(trimmed);
        if local.is_file() {
            local
        } else {
            PathBuf::from(trimmed)
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct ExecRegisterResult {
    #[serde(default)]
    tools: Vec<ExecToolDecl>,
    #[serde(default)]
    sections: Vec<DeclarativeSectionSpec>,
    #[serde(default)]
    admin_routes: bool,
    #[serde(default)]
    hook_routes: bool,
}

#[derive(Debug, Deserialize)]
struct ExecToolDecl {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default = "default_exec_tool_params")]
    parameters: Value,
    #[serde(default)]
    timeout_s: Option<f64>,
    #[serde(default)]
    max_result_chars: Option<usize>,
    #[serde(default)]
    read_only: bool,
    #[serde(default)]
    prompt_args: Vec<String>,
    #[serde(default)]
    network: ToolNetwork,
}

fn default_exec_tool_params() -> Value {
    json!({
        "type": "object",
        "properties": {},
        "additionalProperties": true
    })
}

/// Loads an `exec` plugin, returning both its [`PluginBundle`] and an [`ExecClient`] shutdown handle.
pub async fn load_exec_plugin(
    source: &PluginSource,
    ctx: PluginContext,
) -> anyhow::Result<(PluginBundle, ExecClient)> {
    let exec_spec = source
        .manifest
        .exec
        .as_ref()
        .ok_or_else(|| anyhow!("plugin {}: missing [exec] configuration", source.name()))?;

    let client = ExecClient::spawn(source.name(), &source.folder, exec_spec, &ctx).await?;

    let register_params = json!({
        "plugin": source.name(),
        "tenant_id": ctx.tenant_id,
        "agent": ctx.agent_name,
        "data_dir": ctx.data_dir,
        "config": ctx.config,
        "self_url": ctx.self_url,
    });

    let raw_reg = match client
        .rpc("register", register_params, Some(exec_spec.startup_timeout_s))
        .await
    {
        Ok(val) => val,
        Err(err) => {
            client.shutdown().await;
            return Err(err);
        }
    };

    let reg: ExecRegisterResult = if raw_reg.is_null() {
        ExecRegisterResult::default()
    } else {
        match serde_json::from_value(raw_reg) {
            Ok(parsed) => parsed,
            Err(err) => {
                client.shutdown().await;
                return Err(anyhow!(
                    "plugin {}: invalid register response from exec process: {err}",
                    source.name()
                ));
            }
        }
    };

    let mut bundle = PluginBundle::default();

    for decl in reg.tools {
        let meta = ToolSpecMeta {
            name: decl.name,
            description: decl.description,
            parameters: decl.parameters,
            timeout_s: decl.timeout_s.unwrap_or(exec_spec.timeout_s),
            max_result_chars: decl.max_result_chars.unwrap_or(8000),
            read_only: decl.read_only,
            prompt_args: decl.prompt_args,
            network: decl.network,
        };
        bundle.tools.push(Arc::new(ExecToolHandler {
            meta,
            client: client.clone(),
        }));
    }

    for section in &source.manifest.sections {
        push_static_section(&mut bundle, section, &ctx.config, &ctx.env_secrets);
    }
    for section in &reg.sections {
        push_static_section(&mut bundle, section, &ctx.config, &ctx.env_secrets);
    }

    if reg.admin_routes {
        bundle.admin_routes = Some(build_exec_http_router(client.clone(), "admin"));
    }
    if reg.hook_routes {
        bundle.hook_routes = Some(build_exec_http_router(client.clone(), "hooks"));
    }

    Ok((bundle, client))
}

struct ExecToolHandler {
    meta: ToolSpecMeta,
    client: ExecClient,
}

#[async_trait]
impl ToolHandler for ExecToolHandler {
    fn spec(&self) -> &ToolSpecMeta {
        &self.meta
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let params = json!({
            "name": self.meta.name,
            "args": args,
            "context": {
                "session_id": ctx.session_id,
                "tenant_id": ctx.tenant_id,
                "agent": ctx.agent,
                "user_id": ctx.user_id,
                "channel": ctx.channel,
                "conversation_id": ctx.conversation_id,
                "is_group": ctx.is_group,
                "message_id": ctx.message_id,
                "now": ctx.now.to_rfc3339(),
                "is_proactive": ctx.is_proactive,
            },
        });

        match self
            .client
            .rpc("call_tool", params, Some(self.meta.timeout_s))
            .await
        {
            Ok(Value::Object(obj)) => {
                let text = obj
                    .get("text")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                    .unwrap_or_else(|| {
                        serde_json::to_string(&Value::Object(obj.clone())).unwrap_or_default()
                    });
                let is_error = obj
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let detail = obj
                    .get("detail")
                    .cloned()
                    .unwrap_or_else(|| Value::Object(Map::new()));
                ToolOutput {
                    text: truncate_chars(&text, self.meta.max_result_chars),
                    is_error,
                    detail,
                }
            }
            Ok(Value::String(s)) => ToolOutput::ok(truncate_chars(&s, self.meta.max_result_chars)),
            Ok(other) => ToolOutput::ok(truncate_chars(
                &other.to_string(),
                self.meta.max_result_chars,
            )),
            Err(err) => ToolOutput::err(err.to_string()),
        }
    }
}

fn build_exec_http_router(client: ExecClient, kind: &'static str) -> Router {
    Router::new().fallback(move |req: Request| {
        let client = client.clone();
        async move { forward_exec_http(client, kind, req).await }
    })
}

async fn forward_exec_http(client: ExecClient, kind: &'static str, req: Request) -> Response {
    let method: Method = req.method().clone();
    let path = req.uri().path().to_string();
    let query = req.uri().query().unwrap_or("").to_string();
    let (original_path, original_uri) = match req.extensions().get::<OriginalUri>() {
        Some(OriginalUri(orig)) => (orig.path().to_string(), orig.to_string()),
        None => (path.clone(), req.uri().to_string()),
    };

    let mut headers_map = Map::new();
    for (k, v) in req.headers() {
        if let Ok(val_str) = v.to_str() {
            headers_map.insert(k.as_str().to_string(), Value::String(val_str.to_string()));
        }
    }

    let body_bytes = match to_bytes(req.into_body(), MAX_EXEC_HTTP_BODY_BYTES).await {
        Ok(b) => b,
        Err(_) => {
            return (
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(json!({ "error": { "kind": "too_large", "message": "request body too large" } })),
            )
                .into_response();
        }
    };
    let body_text = String::from_utf8_lossy(&body_bytes).into_owned();

    let params = json!({
        "kind": kind,
        "method": method.as_str(),
        "path": path,
        "original_path": original_path,
        "original_uri": original_uri,
        "query": query,
        "headers": headers_map,
        "body": body_text,
    });

    match client.rpc("handle_http", params, None).await {
        Ok(Value::Object(obj)) => {
            let status_code = obj
                .get("status")
                .and_then(Value::as_u64)
                .and_then(|s| u16::try_from(s).ok())
                .and_then(|s| StatusCode::from_u16(s).ok())
                .unwrap_or(StatusCode::OK);

            let resp_body = match obj.get("body") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Null) | None => String::new(),
                Some(other) => other.to_string(),
            };

            let mut builder = Response::builder().status(status_code);
            let mut has_content_type = false;
            if let Some(Value::Object(hdrs)) = obj.get("headers") {
                for (k, v) in hdrs {
                    if k.eq_ignore_ascii_case("content-type") {
                        has_content_type = true;
                    }
                    if let Some(val_str) = v.as_str() {
                        if let (Ok(hn), Ok(hv)) = (
                            HeaderName::from_bytes(k.as_bytes()),
                            HeaderValue::from_str(val_str),
                        ) {
                            builder = builder.header(hn, hv);
                        }
                    }
                }
            }
            if !has_content_type {
                builder = builder.header("content-type", "application/json");
            }
            builder
                .body(Body::from(resp_body))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        Ok(other) => (StatusCode::OK, Json(other)).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": { "kind": "plugin_error", "message": err.to_string() } })),
        )
            .into_response(),
    }
}
