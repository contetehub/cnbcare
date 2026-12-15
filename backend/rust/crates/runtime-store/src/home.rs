//! Service home directory manager (`home.py` port):
//! - `secret.key`: 64 lowercase hex characters (256-bit AES-GCM key), created atomically on first run,
//!   never overwritten if invalid.
//! - `installed/`: installed plugins directory.
//! - `plugins/<name>/`: per-plugin data directory.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use rand::RngCore;
use thiserror::Error;

pub const DEFAULT_HOME_DIR_NAME: &str = ".contete-agent";
pub const SECRET_KEY_FILE: &str = "secret.key";
pub const INSTALLED_DIR: &str = "installed";
pub const PLUGINS_DATA_DIR: &str = "plugins";

pub const SECRET_KEY_ENV: &str = "AGENT_SECRET_ENCRYPTION_KEY";
pub const DATA_DIR_ENV: &str = "AGENT_DATA_DIR";
pub const PLUGIN_DIR_ENV: &str = "AGENT_PLUGINS_DIR";

#[derive(Debug, Error)]
pub enum HomeError {
    #[error("{path} does not hold a secret key (64 hex characters); restore it from a backup")]
    InvalidSecretKey { path: PathBuf },
    #[error("I/O error in service home {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Manages the local home folder (e.g. `/data` in Docker or `~/.contete-agent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceHome {
    pub root: PathBuf,
}

impl ServiceHome {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn default_home() -> Self {
        let base = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            root: base.join(DEFAULT_HOME_DIR_NAME),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn secret_key_path(&self) -> PathBuf {
        self.root.join(SECRET_KEY_FILE)
    }

    pub fn installed_dir(&self) -> PathBuf {
        self.root.join(INSTALLED_DIR)
    }

    pub fn plugin_data_dir(&self, plugin: &str) -> PathBuf {
        self.root.join(PLUGINS_DATA_DIR).join(plugin)
    }

    /// Ensures the root and `installed/` directories exist.
    pub fn ensure_dirs(&self) -> Result<(), HomeError> {
        fs::create_dir_all(&self.root).map_err(|source| HomeError::Io {
            path: self.root.clone(),
            source,
        })?;
        let installed = self.installed_dir();
        fs::create_dir_all(&installed).map_err(|source| HomeError::Io {
            path: installed,
            source,
        })?;
        Ok(())
    }

    /// Returns the 64-character lowercase hex secret key from `<root>/secret.key`.
    /// Creates the file atomically if missing; never overwrites an existing invalid file.
    pub fn secret_key(&self) -> Result<String, HomeError> {
        let path = self.secret_key_path();
        if !path.exists() {
            fs::create_dir_all(&self.root).map_err(|source| HomeError::Io {
                path: self.root.clone(),
                source,
            })?;

            let mut suffix_bytes = [0u8; 4];
            rand::thread_rng().fill_bytes(&mut suffix_bytes);
            let draft_name = format!("{SECRET_KEY_FILE}.{}.tmp", hex::encode(suffix_bytes));
            let draft = self.root.join(draft_name);

            let mut key_bytes = [0u8; 32];
            rand::thread_rng().fill_bytes(&mut key_bytes);
            let key_line = format!("{}\n", hex::encode(key_bytes));

            let write_res = (|| -> std::io::Result<()> {
                let mut opts = OpenOptions::new();
                opts.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    opts.mode(0o600);
                }
                let mut file = opts.open(&draft)?;
                file.write_all(key_line.as_bytes())?;
                file.sync_all()?;
                Ok(())
            })();

            if let Err(source) = write_res {
                let _ = fs::remove_file(&draft);
                return Err(HomeError::Io {
                    path: draft,
                    source,
                });
            }

            let link_res = fs::hard_link(&draft, &path);
            let _ = fs::remove_file(&draft);

            match link_res {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(source) => {
                    return Err(HomeError::Io { path, source });
                }
            }
        }

        let raw = fs::read_to_string(&path).map_err(|source| HomeError::Io {
            path: path.clone(),
            source,
        })?;
        let key = raw.trim();
        if !is_valid_hex_key(key) {
            return Err(HomeError::InvalidSecretKey { path });
        }
        Ok(key.to_string())
    }

    /// Returns the runtime settings map matching Python `ServiceHome.settings()`.
    pub fn settings(&self) -> Result<BTreeMap<String, String>, HomeError> {
        let key = self.secret_key()?;
        let mut map = BTreeMap::new();
        map.insert(SECRET_KEY_ENV.to_string(), key);
        map.insert(
            DATA_DIR_ENV.to_string(),
            self.root.to_string_lossy().into_owned(),
        );
        map.insert(
            PLUGIN_DIR_ENV.to_string(),
            self.installed_dir().to_string_lossy().into_owned(),
        );
        Ok(map)
    }
}

pub fn is_valid_hex_key(key: &str) -> bool {
    key.len() == 64
        && key
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
