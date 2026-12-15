//! Zero-Python plugin installer (`plugins/install.py` port): stages plugins from a local folder,
//! zip archive (with strict zip-slip & symlink guards), or HTTPS git repository (`clone --depth 1`),
//! verifies their manifest, and atomically swaps them into `/data/installed/<name>`.

use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use agent_proto::valid_channel_name;
use chrono::Utc;
use regex::Regex;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tokio::process::Command;
use url::Url;
use uuid::Uuid;
use zip::ZipArchive;

use crate::manifest::{
    read_manifest, PluginError, PluginManifest, PLUGIN_API, TOML_MANIFEST, YAML_MANIFESTS,
};

pub const MAX_ZIP_BYTES: usize = 20 * 1024 * 1024;
pub const MAX_UNPACKED_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_FILES: usize = 2000;
pub const GIT_TIMEOUT_S: f64 = 120.0;
pub const OUTPUT_TAIL_CHARS: usize = 2000;

const SKIPPED_DIRS: &[&str] = &[".git", "__pycache__", ".deps", "target", "node_modules"];
const UNIX_SYMLINK_MODE: u32 = 0o120000;
const UNIX_TYPE_MASK: u32 = 0o170000;

fn git_ref_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._/-]{0,99}$").expect("valid regex"))
}

/// A validated plugin unpacked in a temporary staging directory, ready to be committed or discarded.
#[derive(Debug, Clone)]
pub struct Staged {
    pub folder: PathBuf,
    pub staging_root: PathBuf,
    pub manifest: PluginManifest,
    pub install: Map<String, Value>,
}

/// Manages staging, committing, and uninstalling dynamic plugins in `<home>/installed`.
#[derive(Debug, Clone)]
pub struct PluginInstaller {
    pub root: PathBuf,
    pub allow_local_git: bool,
    pub git_timeout_s: f64,
}

impl PluginInstaller {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            allow_local_git: false,
            git_timeout_s: GIT_TIMEOUT_S,
        }
    }

    pub fn with_allow_local_git(mut self, allow: bool) -> Self {
        self.allow_local_git = allow;
        self
    }

    pub fn with_git_timeout_s(mut self, timeout_s: f64) -> Self {
        self.git_timeout_s = timeout_s;
        self
    }

    /// Stages a plugin from a local directory on disk.
    pub fn stage_folder(&self, path: &Path) -> Result<Staged, PluginError> {
        let source = fs::canonicalize(path)
            .map_err(|_| PluginError::install(format!("{} is not a folder", path.display())))?;
        if !source.is_dir() {
            return Err(PluginError::install(format!("{} is not a folder", path.display())));
        }
        let staging = self.create_staging_dir()?;
        let target = staging.join("plugin");
        let mut copied_bytes: usize = 0;
        let mut copied_files: usize = 0;
        if let Err(err) = copy_dir_checked(
            &source,
            &target,
            &source,
            &mut copied_files,
            &mut copied_bytes,
        ) {
            remove_tree(&staging);
            return Err(err);
        }

        let mut meta = Map::new();
        meta.insert("kind".into(), Value::String("folder".into()));
        meta.insert(
            "ref".into(),
            Value::String(source.to_string_lossy().into_owned()),
        );
        match self.finalize_staged(&staging, meta) {
            Ok(staged) => Ok(staged),
            Err(err) => {
                remove_tree(&staging);
                Err(err)
            }
        }
    }

    /// Stages a plugin from a zip archive with strict zip-slip, symlink, file-count, and size limits.
    pub fn stage_zip(&self, data: &[u8]) -> Result<Staged, PluginError> {
        if data.len() > MAX_ZIP_BYTES {
            return Err(PluginError::install(format!(
                "the zip may have at most {MAX_ZIP_BYTES} bytes"
            )));
        }
        let staging = self.create_staging_dir()?;
        let target = staging.join("plugin");
        if let Err(err) = unzip_checked(data, &target) {
            remove_tree(&staging);
            return Err(err);
        }

        let mut hasher = Sha256::new();
        hasher.update(data);
        let digest = hex::encode(hasher.finalize());

        let mut meta = Map::new();
        meta.insert("kind".into(), Value::String("zip".into()));
        meta.insert("ref".into(), Value::String(format!("sha256:{digest}")));
        match self.finalize_staged(&staging, meta) {
            Ok(staged) => Ok(staged),
            Err(err) => {
                remove_tree(&staging);
                Err(err)
            }
        }
    }

    /// Stages a plugin from an HTTPS git repository using `git clone --depth 1`.
    pub async fn stage_git(&self, url: &str, git_ref: Option<&str>) -> Result<Staged, PluginError> {
        self.check_git_url(url)?;
        if let Some(r) = git_ref {
            if !git_ref_regex().is_match(r) || r.contains("..") {
                return Err(PluginError::install(
                    "the git ref may use letters, digits and . _ / - only",
                ));
            }
        }

        let staging = self.create_staging_dir()?;
        let target = staging.join("plugin");

        let mut clone_args: Vec<String> = Vec::new();
        if !self.allow_local_git {
            clone_args.push("-c".into());
            clone_args.push("protocol.file.allow=never".into());
        }
        clone_args.extend([
            "clone".into(),
            "--depth".into(),
            "1".into(),
            "--single-branch".into(),
            "--no-tags".into(),
        ]);
        if let Some(r) = git_ref {
            clone_args.push("--branch".into());
            clone_args.push(r.to_string());
        }
        clone_args.push("--".into());
        clone_args.push(url.to_string());
        clone_args.push(target.to_string_lossy().into_owned());

        if let Err(err) = run_git(&clone_args, self.git_timeout_s).await {
            remove_tree(&staging);
            return Err(err);
        }

        let rev_args = vec![
            "-C".to_string(),
            target.to_string_lossy().into_owned(),
            "rev-parse".to_string(),
            "HEAD".to_string(),
        ];
        let commit = match run_git(&rev_args, self.git_timeout_s).await {
            Ok(stdout) => stdout.trim().to_string(),
            Err(err) => {
                remove_tree(&staging);
                return Err(err);
            }
        };

        remove_tree(&target.join(".git"));

        let mut meta = Map::new();
        meta.insert("kind".into(), Value::String("git".into()));
        meta.insert("ref".into(), Value::String(url.to_string()));
        meta.insert(
            "git_ref".into(),
            git_ref.map(|s| Value::String(s.to_string())).unwrap_or(Value::Null),
        );
        meta.insert("commit".into(), Value::String(commit));

        match self.finalize_staged(&staging, meta) {
            Ok(staged) => Ok(staged),
            Err(err) => {
                remove_tree(&staging);
                Err(err)
            }
        }
    }

    /// Atomically replaces `root/<name>` with the staged plugin folder and cleans up staging.
    pub fn commit(&self, staged: &Staged) -> Result<PathBuf, PluginError> {
        let target = self.root.join(&staged.manifest.name);
        let old = if target.exists() {
            let backup = self.root.join(format!(
                ".old-{}-{}",
                staged.manifest.name,
                &Uuid::new_v4().simple().to_string()[..8]
            ));
            fs::rename(&target, &backup).map_err(|err| {
                PluginError::install(format!(
                    "cannot back up previous plugin folder {}: {err}",
                    target.display()
                ))
            })?;
            Some(backup)
        } else {
            None
        };

        if let Err(err) = fs::rename(&staged.folder, &target) {
            if let Some(ref backup) = old {
                let _ = fs::rename(backup, &target);
            }
            remove_tree(&staged.staging_root);
            return Err(PluginError::install(format!(
                "cannot move staged plugin into {}: {err}",
                target.display()
            )));
        }

        remove_tree(&staged.staging_root);
        if let Some(backup) = old {
            remove_tree(&backup);
        }
        Ok(target)
    }

    pub fn discard(&self, staged: &Staged) {
        remove_tree(&staged.staging_root);
    }

    pub fn uninstall(&self, name: &str) -> Result<(), PluginError> {
        if !valid_channel_name(name) {
            return Err(PluginError::install(format!("invalid plugin name {name:?}")));
        }
        remove_tree(&self.root.join(name));
        Ok(())
    }

    fn create_staging_dir(&self) -> Result<PathBuf, PluginError> {
        fs::create_dir_all(&self.root).map_err(|err| {
            PluginError::install(format!(
                "cannot create installed plugins folder {}: {err}",
                self.root.display()
            ))
        })?;
        let staging = self
            .root
            .join(format!(".staging-{}", Uuid::new_v4().simple()));
        fs::create_dir(&staging).map_err(|err| {
            PluginError::install(format!(
                "cannot create staging folder {}: {err}",
                staging.display()
            ))
        })?;
        Ok(staging)
    }

    fn finalize_staged(
        &self,
        staging: &Path,
        mut install: Map<String, Value>,
    ) -> Result<Staged, PluginError> {
        let unpacked = staging.join("plugin");
        let mut folder = find_plugin_root(&unpacked)?;
        refuse_links(&folder, &folder)?;

        let manifest = read_manifest(&folder)
            .map_err(|err| PluginError::install(format!("the manifest cannot be read: {}", err.message)))?
            .ok_or_else(|| {
                PluginError::install("no plugin.toml or plugin.yaml at the top of the plugin")
            })?;

        if manifest.api != PLUGIN_API {
            return Err(PluginError::install(format!(
                "plugin API {}; this service speaks {PLUGIN_API}",
                manifest.api
            )));
        }

        if folder != unpacked {
            let moved = staging.join("plugin-root");
            fs::rename(&folder, &moved).map_err(|err| {
                PluginError::install(format!("cannot relocate nested plugin folder: {err}"))
            })?;
            remove_tree(&unpacked);
            fs::rename(&moved, &unpacked).map_err(|err| {
                PluginError::install(format!("cannot finalize staged plugin folder: {err}"))
            })?;
            folder = unpacked;
        }

        install.insert("version".into(), Value::String(manifest.version.clone()));
        install.insert(
            "installed_at".into(),
            Value::String(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
        );

        Ok(Staged {
            folder,
            staging_root: staging.to_path_buf(),
            manifest,
            install,
        })
    }

    fn check_git_url(&self, url: &str) -> Result<(), PluginError> {
        if url.starts_with('-') || url.len() > 500 {
            return Err(PluginError::install("not a git URL"));
        }
        if let Ok(parsed) = Url::parse(url) {
            if parsed.scheme() == "https" && parsed.host_str().is_some() {
                if !parsed.username().is_empty() || parsed.password().is_some() {
                    return Err(PluginError::install(
                        "credentials in the URL are not accepted; use a public repository",
                    ));
                }
                return Ok(());
            }
            if self.allow_local_git && parsed.scheme() == "file" {
                return Ok(());
            }
        }
        if self.allow_local_git && Path::new(url).is_dir() {
            return Ok(());
        }
        Err(PluginError::install("use an https:// git URL"))
    }
}

async fn run_git(args: &[String], timeout_s: f64) -> Result<String, PluginError> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let dur = Duration::from_secs_f64(timeout_s.max(1.0));
    let output = tokio::time::timeout(dur, cmd.output())
        .await
        .map_err(|_| PluginError::install(format!("git took longer than {timeout_s:.0}s")))?
        .map_err(|err| PluginError::install(format!("cannot run git: {err}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let msg = if !stderr.trim().is_empty() {
            stderr.trim()
        } else {
            stdout.trim()
        };
        let tail: String = msg
            .chars()
            .rev()
            .take(OUTPUT_TAIL_CHARS)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        let code = output.status.code().unwrap_or(-1);
        return Err(PluginError::install(format!(
            "git failed (exit {code}): {tail}"
        )));
    }

    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn copy_dir_checked(
    src: &Path,
    dst: &Path,
    root: &Path,
    file_count: &mut usize,
    total_bytes: &mut usize,
) -> Result<(), PluginError> {
    fs::create_dir_all(dst).map_err(|err| {
        PluginError::install(format!("cannot create folder {}: {err}", dst.display()))
    })?;

    let entries = fs::read_dir(src).map_err(|err| {
        PluginError::install(format!("cannot read folder {}: {err}", src.display()))
    })?;

    for entry_res in entries {
        let entry = entry_res.map_err(|err| {
            PluginError::install(format!("cannot read directory entry: {err}"))
        })?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if SKIPPED_DIRS.contains(&name_str.as_ref()) || name_str.ends_with(".pyc") {
            continue;
        }
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|err| {
            PluginError::install(format!("cannot inspect {}: {err}", path.display()))
        })?;
        if meta.file_type().is_symlink() {
            let rel = path.strip_prefix(root).unwrap_or(&path);
            return Err(PluginError::install(format!(
                "{} is a link; plugins may not hold links",
                rel.display()
            )));
        }

        *file_count += 1;
        if *file_count > MAX_FILES {
            return Err(PluginError::install(format!(
                "the plugin may hold at most {MAX_FILES} entries"
            )));
        }

        let target_path = dst.join(&name);
        if meta.is_dir() {
            copy_dir_checked(&path, &target_path, root, file_count, total_bytes)?;
        } else if meta.is_file() {
            *total_bytes = total_bytes.saturating_add(meta.len() as usize);
            if *total_bytes > MAX_UNPACKED_BYTES {
                return Err(PluginError::install(format!(
                    "the plugin unpacks to more than {MAX_UNPACKED_BYTES} bytes"
                )));
            }
            fs::copy(&path, &target_path).map_err(|err| {
                PluginError::install(format!("cannot copy {}: {err}", path.display()))
            })?;
        }
    }
    Ok(())
}

fn unzip_checked(data: &[u8], target: &Path) -> Result<(), PluginError> {
    let cursor = Cursor::new(data);
    let mut archive = ZipArchive::new(cursor)
        .map_err(|_| PluginError::install("not a zip file"))?;

    if archive.len() > MAX_FILES {
        return Err(PluginError::install(format!(
            "the zip may hold at most {MAX_FILES} entries"
        )));
    }

    fs::create_dir_all(target).map_err(|err| {
        PluginError::install(format!("cannot create unpack folder {}: {err}", target.display()))
    })?;
    let canonical_target = fs::canonicalize(target).map_err(|err| {
        PluginError::install(format!("cannot canonicalize unpack folder: {err}"))
    })?;

    let mut remaining_bytes: usize = MAX_UNPACKED_BYTES;
    let mut buf = [0u8; 64 * 1024];

    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx).map_err(|err| {
            PluginError::install(format!("cannot read zip entry #{idx}: {err}"))
        })?;
        let raw_name = entry.name().to_string();
        if let Some(mode) = entry.unix_mode() {
            if (mode & UNIX_TYPE_MASK) == UNIX_SYMLINK_MODE {
                return Err(PluginError::install(format!(
                    "the zip entry {raw_name:?} is a link"
                )));
            }
        }
        let dest_path = checked_zip_member_path(&raw_name, &canonical_target)?;

        if entry.is_dir() {
            fs::create_dir_all(&dest_path).map_err(|err| {
                PluginError::install(format!("cannot create zip directory {raw_name:?}: {err}"))
            })?;
            continue;
        }

        if let Some(parent) = dest_path.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                PluginError::install(format!("cannot create parent dir for {raw_name:?}: {err}"))
            })?;
        }

        let mut out = File::create(&dest_path).map_err(|err| {
            PluginError::install(format!("cannot extract {raw_name:?}: {err}"))
        })?;

        loop {
            let n = entry.read(&mut buf).map_err(|err| {
                PluginError::install(format!("cannot read zip data for {raw_name:?}: {err}"))
            })?;
            if n == 0 {
                break;
            }
            if n > remaining_bytes {
                return Err(PluginError::install(format!(
                    "the zip unpacks to more than {MAX_UNPACKED_BYTES} bytes"
                )));
            }
            remaining_bytes -= n;
            out.write_all(&buf[..n]).map_err(|err| {
                PluginError::install(format!("cannot write extracted file {raw_name:?}: {err}"))
            })?;
        }
    }

    Ok(())
}

fn checked_zip_member_path(raw_name: &str, canonical_target: &Path) -> Result<PathBuf, PluginError> {
    let normalized = raw_name.replace('\\', "/");
    if normalized.is_empty()
        || normalized.starts_with('/')
        || normalized.contains(':')
        || normalized.contains('\0')
    {
        return Err(PluginError::install(format!(
            "the zip entry {raw_name:?} leaves the plugin folder"
        )));
    }
    let parts: Vec<&str> = normalized
        .split('/')
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() || parts.iter().any(|p| *p == "." || *p == "..") {
        return Err(PluginError::install(format!(
            "the zip entry {raw_name:?} leaves the plugin folder"
        )));
    }

    let mut path = canonical_target.to_path_buf();
    for part in parts {
        path.push(part);
    }
    if !path.starts_with(canonical_target) {
        return Err(PluginError::install(format!(
            "the zip entry {raw_name:?} leaves the plugin folder"
        )));
    }
    Ok(path)
}

fn find_plugin_root(unpacked: &Path) -> Result<PathBuf, PluginError> {
    if has_manifest(unpacked) {
        return Ok(unpacked.to_path_buf());
    }
    let entries: Vec<PathBuf> = fs::read_dir(unpacked)
        .map_err(|err| PluginError::install(format!("cannot read staged folder: {err}")))?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| !n.starts_with('.') && n != "__MACOSX")
        })
        .collect();
    if entries.len() == 1 && entries[0].is_dir() && has_manifest(&entries[0]) {
        return Ok(entries[0].clone());
    }
    Err(PluginError::install(
        "no plugin.toml or plugin.yaml at the top of the plugin",
    ))
}

fn has_manifest(folder: &Path) -> bool {
    if folder.join(TOML_MANIFEST).is_file() {
        return true;
    }
    YAML_MANIFESTS.iter().any(|n| folder.join(n).is_file())
}

fn refuse_links(dir: &Path, root: &Path) -> Result<(), PluginError> {
    let entries = fs::read_dir(dir).map_err(|err| {
        PluginError::install(format!("cannot scan {}: {err}", dir.display()))
    })?;
    for entry_res in entries {
        let entry = entry_res.map_err(|err| {
            PluginError::install(format!("cannot read entry in {}: {err}", dir.display()))
        })?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|err| {
            PluginError::install(format!("cannot inspect {}: {err}", path.display()))
        })?;
        if meta.file_type().is_symlink() {
            let rel = path.strip_prefix(root).unwrap_or(&path);
            return Err(PluginError::install(format!(
                "{} is a link; plugins may not hold links",
                rel.display()
            )));
        }
        if meta.is_dir() {
            refuse_links(&path, root)?;
        }
    }
    Ok(())
}

/// Removes a directory tree, clearing read-only attributes first (needed for git pack files on Windows).
pub fn remove_tree(path: &Path) {
    if !path.exists() {
        return;
    }
    if fs::remove_dir_all(path).is_ok() {
        return;
    }
    clear_readonly_recursive(path);
    let _ = fs::remove_dir_all(path);
}

fn clear_readonly_recursive(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
        if meta.is_dir() {
            if let Ok(entries) = fs::read_dir(path) {
                for entry in entries.flatten() {
                    clear_readonly_recursive(&entry.path());
                }
            }
        }
    }
}
