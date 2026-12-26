//! Bun bridge process supervisor: detection, installation, lifecycle, health polling,
//! and restart backoff.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rand::rngs::OsRng;
use rand::RngCore;
use regex::Regex;
use serde::Serialize;
use serde_json::{json, Value};

use crate::client::BridgeClient;

pub const COPIED: &[&str] = &["package.json", "bun.lock", "tsconfig.json", "src"];
pub const BUNDLED_PACKAGES: &[&str] = &["hono", "zca-js"];
pub const MIN_BUN: (u32, u32) = (1, 2);
pub const INSTALL_TIMEOUT_S: u64 = 15 * 60;
pub const HEALTH_TIMEOUT_S: u64 = 30;
pub const RESTART_PAUSES_S: &[u64] = &[2, 5, 30, 60];
pub const CHECK_EVERY_S: u64 = 2;
pub const MAX_LOG_LINES: usize = 40;
pub const PASSED_ENV: &[&str] = &[
    "PATH",
    "PATHEXT",
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "WINDIR",
    "TEMP",
    "TMP",
    "HOME",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "LANG",
    "ZALO_SHARED_MEDIA_DIR",
    "ZALO_DATA_DIR",
];

pub const BUNDLED_REFUSAL: &str =
    "cầu nối có sẵn trong bản cài của connector, không cần cài hay gỡ";

#[derive(Debug, Clone, Default, Serialize)]
pub struct BridgeStatus {
    pub installed: bool,
    pub bundled: bool,
    pub installing: bool,
    pub version: Option<String>,
    pub running: bool,
    pub error: Option<String>,
    pub log: Vec<String>,
}

impl BridgeStatus {
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

struct RunningBridge {
    child: Child,
    #[allow(dead_code)]
    started: Instant,
}

impl Drop for RunningBridge {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[derive(Default)]
struct SupervisorState {
    client: Option<BridgeClient>,
    running: bool,
    installing: bool,
    error: Option<String>,
    log: Vec<String>,
    failures: usize,
    retry_at: Option<Instant>,
}

/// Manages the Bun bridge process on loopback with fresh per-run HMAC secrets.
pub struct BridgeSupervisor {
    data_dir: PathBuf,
    self_url: String,
    bundled: Option<PathBuf>,
    external: Option<BridgeClient>,
    on_restart: Arc<dyn Fn() + Send + Sync>,
    generation: AtomicU64,
    state: Mutex<SupervisorState>,
    process: tokio::sync::Mutex<Option<RunningBridge>>,
}

impl BridgeSupervisor {
    pub fn new(
        data_dir: PathBuf,
        self_url: String,
        bundled: Option<PathBuf>,
        on_restart: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        Self::with_external(data_dir, self_url, bundled, on_restart, None)
    }

    pub fn with_external(
        data_dir: PathBuf,
        self_url: String,
        bundled: Option<PathBuf>,
        on_restart: Arc<dyn Fn() + Send + Sync>,
        external: Option<BridgeClient>,
    ) -> Self {
        let initial_gen = if external.is_some() { 1 } else { 0 };
        Self {
            data_dir,
            self_url,
            bundled,
            external,
            on_restart,
            generation: AtomicU64::new(initial_gen),
            state: Mutex::new(SupervisorState::default()),
            process: tokio::sync::Mutex::new(None),
        }
    }

    /// Grows each time a new bridge process comes up; channels on older runs must restart.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Running bridge client, or `None` while stopped.
    pub fn client(&self) -> Option<BridgeClient> {
        if let Some(ext) = &self.external {
            return Some(ext.clone());
        }
        self.state
            .lock()
            .expect("bridge supervisor state poisoned")
            .client
            .clone()
    }

    /// Active bridge HMAC secret, or `None` while stopped.
    pub fn secret(&self) -> Option<String> {
        self.client().map(|client| client.secret().to_string())
    }

    /// Whether a bundled or installed (or external) bridge is available.
    pub fn installed(&self) -> bool {
        self.external.is_some() || self.bundled_ready() || self.read_marker().is_some()
    }

    /// Snapshot of current bridge status.
    pub fn status(&self) -> BridgeStatus {
        if self.external.is_some() {
            return BridgeStatus {
                installed: true,
                bundled: false,
                installing: false,
                version: Some("external".to_string()),
                running: true,
                error: None,
                log: Vec::new(),
            };
        }
        let state = self
            .state
            .lock()
            .expect("bridge supervisor state poisoned");
        let log = tail_lines(&state.log, MAX_LOG_LINES);
        if self.bundled_ready() {
            return BridgeStatus {
                installed: true,
                bundled: true,
                installing: false,
                version: package_version(self.bundled_folder()),
                running: state.running,
                error: state.error.clone(),
                log,
            };
        }
        let marker = self.read_marker();
        let version = marker
            .as_ref()
            .and_then(|m| m.get("version"))
            .and_then(Value::as_str)
            .map(str::to_string);
        BridgeStatus {
            installed: marker.is_some(),
            bundled: false,
            installing: state.installing,
            version,
            running: state.running,
            error: state.error.clone(),
            log,
        }
    }

    /// Copy bridge sources into `<data_dir>/bridge` and install production packages via `bun`.
    pub async fn install(&self) -> Result<BridgeStatus, String> {
        if self.external.is_some() {
            return Err("the bridge is run outside this service".to_string());
        }
        if self.bundled_ready() {
            return Err(BUNDLED_REFUSAL.to_string());
        }
        {
            let mut state = self
                .state
                .lock()
                .expect("bridge supervisor state poisoned");
            if state.installing {
                return Err("an install is already running".to_string());
            }
            state.installing = true;
            state.error = None;
        }

        let result = self.run_install().await;

        {
            let mut state = self
                .state
                .lock()
                .expect("bridge supervisor state poisoned");
            state.installing = false;
            if let Err(err) = &result {
                state.error = Some(err.clone());
            }
        }

        result?;
        Ok(self.status())
    }

    async fn run_install(&self) -> Result<(), String> {
        let Some(source) = self.bundled.clone() else {
            return Err("không thấy mã nguồn cầu nối (ZALO_BRIDGE_DIR)".to_string());
        };
        if !source.join("package.json").is_file() {
            return Err("không thấy mã nguồn cầu nối (ZALO_BRIDGE_DIR)".to_string());
        }
        let Some(bun) = find_bun() else {
            return Err("cài bun 1.2+ trên máy chủ trước".to_string());
        };

        let (code, out) =
            run_command_capture(&bun, &["--version"], &source, Duration::from_secs(30)).await?;
        let version = parse_bun_version(&out);
        if code != 0 || version.is_none() || version < Some(MIN_BUN) {
            let shown = out.trim();
            let detail = if shown.is_empty() { "không rõ" } else { shown };
            return Err(format!("cần bun 1.2 trở lên (máy chủ có {detail})"));
        }
        let version = version.expect("checked above");

        let root = self.bridge_root();
        let source_for_copy = source.clone();
        let root_for_copy = root.clone();
        let (target, pkg_version_value) = tokio::task::spawn_blocking(move || {
            let pkg_raw = fs::read_to_string(source_for_copy.join("package.json"))
                .map_err(|err| format!("không đọc được package.json: {err}"))?;
            let package: Value = serde_json::from_str(&pkg_raw)
                .map_err(|err| format!("package.json không hợp lệ: {err}"))?;
            let version_val = package.get("version").cloned().unwrap_or(Value::Null);
            let version_dir = match &version_val {
                Value::String(s) if !s.is_empty() => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => "0".to_string(),
            };
            let target = root_for_copy.join(&version_dir);
            let _ = fs::remove_dir_all(&root_for_copy);
            fs::create_dir_all(&target)
                .map_err(|err| format!("không tạo được thư mục cài cầu nối: {err}"))?;
            for name in COPIED {
                let origin = source_for_copy.join(name);
                let dest = target.join(name);
                if origin.is_dir() {
                    copy_dir_filtered(&origin, &dest)?;
                } else {
                    fs::copy(&origin, &dest)
                        .map_err(|err| format!("không sao chép được {name}: {err}"))?;
                }
            }
            Ok::<(PathBuf, Value), String>((target, version_val))
        })
        .await
        .map_err(|err| format!("lỗi tác vụ sao chép cầu nối: {err}"))??;

        let (install_code, install_out) = run_command_capture(
            &bun,
            &["install", "--frozen-lockfile", "--production"],
            &target,
            Duration::from_secs(INSTALL_TIMEOUT_S),
        )
        .await?;

        let log_lines: Vec<String> = install_out.lines().map(str::to_string).collect();
        let kept_log = tail_lines(&log_lines, MAX_LOG_LINES);
        {
            let mut state = self
                .state
                .lock()
                .expect("bridge supervisor state poisoned");
            state.log = kept_log;
        }

        if install_code != 0 {
            let root_for_clean = root.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = fs::remove_dir_all(&root_for_clean);
            })
            .await;
            return Err("bun install thất bại (xem log)".to_string());
        }

        let target_name = target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        let marker = json!({
            "version": pkg_version_value,
            "bun": format!("{}.{}", version.0, version.1),
            "folder": target_name,
        });
        let marker_path = root.join("installed.json");
        tokio::task::spawn_blocking(move || {
            let encoded = serde_json::to_string(&marker)
                .map_err(|err| format!("lỗi ghi installed.json: {err}"))?;
            fs::write(marker_path, encoded)
                .map_err(|err| format!("không ghi được installed.json: {err}"))
        })
        .await
        .map_err(|err| format!("lỗi tác vụ ghi installed.json: {err}"))??;

        Ok(())
    }

    /// Stop the running bridge and remove the installed directory in `<data_dir>/bridge`.
    pub async fn uninstall(&self) -> Result<BridgeStatus, String> {
        if self.external.is_some() {
            return Err("the bridge is run outside the plugin".to_string());
        }
        if self.bundled_ready() {
            return Err(BUNDLED_REFUSAL.to_string());
        }
        self.stop().await;
        let root = self.bridge_root();
        let _ = tokio::task::spawn_blocking(move || {
            let _ = fs::remove_dir_all(&root);
        })
        .await;
        {
            let mut state = self
                .state
                .lock()
                .expect("bridge supervisor state poisoned");
            state.error = None;
            state.log.clear();
        }
        Ok(self.status())
    }

    /// Supervision loop: keeps the bridge running while installed and `wanted()` returns `true`.
    pub async fn keep_running(&self, wanted: Arc<dyn Fn() -> bool + Send + Sync>) {
        if self.external.is_some() {
            std::future::pending::<()>().await;
            return;
        }
        loop {
            self.step(wanted()).await;
            tokio::time::sleep(Duration::from_secs(CHECK_EVERY_S)).await;
        }
    }

    /// Stop the running bridge child process cleanly.
    pub async fn stop(&self) {
        let running = {
            let mut guard = self.process.lock().await;
            let taken = guard.take();
            let mut state = self
                .state
                .lock()
                .expect("bridge supervisor state poisoned");
            state.client = None;
            state.running = false;
            taken
        };
        if let Some(mut handle) = running {
            let _ = tokio::task::spawn_blocking(move || {
                terminate_child(&mut handle.child);
            })
            .await;
            tracing::info!("Zalo bridge stopped");
        }
    }

    /// One supervision round: reap exited child, stop if unwanted, or start after backoff.
    pub async fn step(&self, wanted: bool) {
        if self.external.is_some() {
            return;
        }
        let mut proc_guard = self.process.lock().await;

        // 1. Notice a dead process
        let exited_status = match proc_guard.as_mut() {
            Some(handle) => match handle.child.try_wait() {
                Ok(Some(status)) => Some(status.code()),
                Ok(None) => None,
                Err(_) => Some(None),
            },
            None => None,
        };
        if let Some(exit_code) = exited_status {
            let _ = proc_guard.take();
            let reason = match exit_code {
                Some(code) => format!("the bridge exited with code {code}"),
                None => "the bridge exited with code None".to_string(),
            };
            let mut state = self
                .state
                .lock()
                .expect("bridge supervisor state poisoned");
            state.client = None;
            state.running = false;
            record_failure(&mut state, reason);
        }

        // 2. Stop if no longer wanted or not installed
        if !wanted || !self.installed() {
            if let Some(mut handle) = proc_guard.take() {
                {
                    let mut state = self
                        .state
                        .lock()
                        .expect("bridge supervisor state poisoned");
                    state.client = None;
                    state.running = false;
                }
                drop(proc_guard);
                let _ = tokio::task::spawn_blocking(move || {
                    terminate_child(&mut handle.child);
                })
                .await;
                tracing::info!("Zalo bridge stopped");
            }
            return;
        }

        // 3. Start if not running and backoff window elapsed
        let should_start = if proc_guard.is_some() {
            false
        } else {
            let state = self
                .state
                .lock()
                .expect("bridge supervisor state poisoned");
            match state.retry_at {
                None => true,
                Some(at) => Instant::now() >= at,
            }
        };

        if should_start {
            self.start_locked(&mut proc_guard).await;
        }
    }

    async fn start_locked(&self, proc_guard: &mut Option<RunningBridge>) {
        if self.self_url.is_empty() {
            let mut state = self
                .state
                .lock()
                .expect("bridge supervisor state poisoned");
            state.error = Some("the service is not listening yet".to_string());
            return;
        }
        let Some(bun) = find_bun() else {
            let mut state = self
                .state
                .lock()
                .expect("bridge supervisor state poisoned");
            record_failure(&mut state, "bun is not installed on this machine".to_string());
            return;
        };

        let folder = if self.bundled_ready() {
            self.bundled_folder().to_path_buf()
        } else {
            self.installed_folder()
        };

        let port = match allocate_free_port() {
            Ok(port) => port,
            Err(err) => {
                let mut state = self
                    .state
                    .lock()
                    .expect("bridge supervisor state poisoned");
                record_failure(&mut state, format!("failed to bind loopback port: {err}"));
                return;
            }
        };

        let secret = generate_secret_hex();
        let env = build_bridge_env(&self.self_url, port, &secret, &self.data_dir);
        let log_path = self.data_dir.join("bridge.log");
        let _ = fs::create_dir_all(self.data_dir.join("shared_media"));

        let mut child = match spawn_bridge(&bun, &folder, &env, &log_path) {
            Ok(child) => child,
            Err(err) => {
                let mut state = self
                    .state
                    .lock()
                    .expect("bridge supervisor state poisoned");
                record_failure(&mut state, format!("failed to spawn bun bridge: {err}"));
                return;
            }
        };

        let client = BridgeClient::new(format!("http://127.0.0.1:{port}"), secret);
        let deadline = Instant::now() + Duration::from_secs(HEALTH_TIMEOUT_S);
        while !client.health().await {
            let exited = matches!(child.try_wait(), Ok(Some(_)) | Err(_));
            if exited || Instant::now() > deadline {
                let _ = tokio::task::spawn_blocking(move || {
                    terminate_child(&mut child);
                })
                .await;
                let mut state = self
                    .state
                    .lock()
                    .expect("bridge supervisor state poisoned");
                record_failure(
                    &mut state,
                    "the bridge did not come up (see bridge.log)".to_string(),
                );
                return;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }

        *proc_guard = Some(RunningBridge {
            child,
            started: Instant::now(),
        });
        {
            let mut state = self
                .state
                .lock()
                .expect("bridge supervisor state poisoned");
            state.client = Some(client);
            state.running = true;
            state.failures = 0;
            state.error = None;
            state.retry_at = None;
        }
        self.generation.fetch_add(1, Ordering::SeqCst);
        tracing::info!(port, "Zalo bridge running");
        (self.on_restart)();
    }

    fn bundled_folder(&self) -> &Path {
        self.bundled.as_deref().unwrap_or_else(|| Path::new(""))
    }

    fn bundled_ready(&self) -> bool {
        let Some(bundled) = &self.bundled else {
            return false;
        };
        let modules = bundled.join("node_modules");
        BUNDLED_PACKAGES
            .iter()
            .all(|name| modules.join(name).is_dir())
    }

    fn bridge_root(&self) -> PathBuf {
        self.data_dir.join("bridge")
    }

    fn read_marker(&self) -> Option<serde_json::Map<String, Value>> {
        let raw = fs::read_to_string(self.bridge_root().join("installed.json")).ok()?;
        let parsed: Value = serde_json::from_str(&raw).ok()?;
        parsed.as_object().cloned()
    }

    fn installed_folder(&self) -> PathBuf {
        let folder = self
            .read_marker()
            .and_then(|m| m.get("folder").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_default();
        self.bridge_root().join(folder)
    }
}

fn record_failure(state: &mut SupervisorState, reason: String) {
    state.failures = state.failures.saturating_add(1);
    let idx = state.failures.min(RESTART_PAUSES_S.len()) - 1;
    let pause_s = RESTART_PAUSES_S[idx];
    state.error = Some(reason.clone());
    state.retry_at = Some(Instant::now() + Duration::from_secs(pause_s));
    tracing::warn!(
        reason = %reason,
        retry_in_s = pause_s,
        "Zalo bridge failed; scheduling restart"
    );
}

fn tail_lines(lines: &[String], max: usize) -> Vec<String> {
    if lines.len() <= max {
        lines.to_vec()
    } else {
        lines[lines.len() - max..].to_vec()
    }
}

fn package_version(folder: &Path) -> Option<String> {
    let raw = fs::read_to_string(folder.join("package.json")).ok()?;
    let parsed: Value = serde_json::from_str(&raw).ok()?;
    let obj = parsed.as_object()?;
    match obj.get("version") {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

fn parse_bun_version(text: &str) -> Option<(u32, u32)> {
    let re = Regex::new(r"v?(\d+)\.(\d+)").ok()?;
    let caps = re.captures(text)?;
    let major = caps.get(1)?.as_str().parse::<u32>().ok()?;
    let minor = caps.get(2)?.as_str().parse::<u32>().ok()?;
    Some((major, minor))
}

fn allocate_free_port() -> std::io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    Ok(listener.local_addr()?.port())
}

fn generate_secret_hex() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn build_bridge_env(
    self_url: &str,
    port: u16,
    secret: &str,
    data_dir: &Path,
) -> HashMap<String, String> {
    let mut env = HashMap::new();
    for (key, value) in std::env::vars() {
        let upper = key.to_ascii_uppercase();
        if PASSED_ENV.iter().any(|allowed| *allowed == upper) {
            env.insert(key, value);
        }
    }
    env.insert(
        "CONTETE_ZALO_PERSONAL_ENABLED".to_string(),
        "true".to_string(),
    );
    env.insert(
        "CONTETE_ZALO_BRIDGE_SECRET".to_string(),
        secret.to_string(),
    );
    env.insert(
        "CONTETE_ZALO_BRIDGE_HOST".to_string(),
        "127.0.0.1".to_string(),
    );
    env.insert("CONTETE_ZALO_BRIDGE_PORT".to_string(), port.to_string());
    env.insert(
        "CONTETE_API_BASE_URL".to_string(),
        format!("{self_url}/v1/hooks/zalo"),
    );
    env.insert("ZALO_BRIDGE_LOG_LEVEL".to_string(), "info".to_string());
    env.retain(|k, _| !k.eq_ignore_ascii_case("ZALO_DATA_DIR"));
    env.insert(
        "ZALO_DATA_DIR".to_string(),
        data_dir.to_string_lossy().to_string(),
    );
    let shared_media_present = env
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("ZALO_SHARED_MEDIA_DIR") && !v.trim().is_empty());
    if !shared_media_present {
        env.retain(|k, _| !k.eq_ignore_ascii_case("ZALO_SHARED_MEDIA_DIR"));
        env.insert(
            "ZALO_SHARED_MEDIA_DIR".to_string(),
            data_dir.join("shared_media").to_string_lossy().to_string(),
        );
    }
    env
}

fn find_bun() -> Option<PathBuf> {
    if let Some(path_os) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_os) {
            if cfg!(windows) {
                for ext in [".exe", ".cmd"] {
                    let candidate = dir.join(format!("bun{ext}"));
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            } else {
                let candidate = dir.join("bun");
                if is_executable_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }

    if cfg!(windows) {
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            let candidate = PathBuf::from(profile).join(".bun").join("bin").join("bun.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    } else {
        let standard = PathBuf::from("/usr/local/bin/bun");
        if is_executable_file(&standard) {
            return Some(standard);
        }
        if let Some(home) = std::env::var_os("HOME") {
            let candidate = PathBuf::from(home).join(".bun").join("bin").join("bun");
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }

    None
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    match fs::metadata(path) {
        Ok(meta) => meta.is_file() && (meta.permissions().mode() & 0o111 != 0),
        Err(_) => false,
    }
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

fn spawn_bridge(
    bun: &Path,
    cwd: &Path,
    env: &HashMap<String, String>,
    log_path: &Path,
) -> std::io::Result<Child> {
    if let Some(parent) = log_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let stdout_file = OpenOptions::new().create(true).append(true).open(log_path)?;
    let stderr_file = stdout_file.try_clone()?;
    Command::new(bun)
        .arg("src/index.ts")
        .current_dir(cwd)
        .env_clear()
        .envs(env)
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file))
        .stdin(Stdio::null())
        .spawn()
}

fn terminate_child(child: &mut Child) {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    #[cfg(unix)]
    {
        let pid = child.id().to_string();
        let _ = Command::new("kill")
            .arg("-TERM")
            .arg(pid)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

async fn run_command_capture(
    program: &Path,
    args: &[&str],
    cwd: &Path,
    timeout: Duration,
) -> Result<(i32, String), String> {
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::time::timeout(timeout, cmd.output())
        .await
        .map_err(|_| format!("lệnh {:?} hết thời gian chờ", program))?
        .map_err(|err| format!("không chạy được {:?}: {err}", program))?;
    let code = output.status.code().unwrap_or(-1);
    let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
    combined.push_str(&String::from_utf8_lossy(&output.stderr));
    Ok((code, combined))
}

fn is_ignored_test_file(name: &str) -> bool {
    name.ends_with(".test.ts") || (name.starts_with("test-") && name.ends_with(".ts"))
}

fn copy_dir_filtered(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst)
        .map_err(|err| format!("không tạo được thư mục {}: {err}", dst.display()))?;
    let entries = fs::read_dir(src)
        .map_err(|err| format!("không đọc được thư mục {}: {err}", src.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("lỗi duyệt thư mục: {err}"))?;
        let file_name = entry.file_name();
        let name_str = file_name.to_string_lossy();
        if is_ignored_test_file(&name_str) {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&file_name);
        if from.is_dir() {
            copy_dir_filtered(&from, &to)?;
        } else {
            fs::copy(&from, &to)
                .map_err(|err| format!("không sao chép được {}: {err}", from.display()))?;
        }
    }
    Ok(())
}
