//! Safe local-volume and in-memory clinical media storage with anti-path-traversal key validation.
//!
//! Ported from `apps/api/pema/clinic/media_storage.py`.

use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

use async_trait::async_trait;
use regex::Regex;
use uuid::Uuid;

use crate::error::CryptoError;

/// Maximum permitted media key length.
pub const MAX_KEY_LENGTH: usize = 200;

/// Default media subdirectory under `PEMA_DATA_DIR` (`<data_dir>/media`).
pub const DEFAULT_MEDIA_SUBDIR: &str = "media";

static KEY_PATTERN: OnceLock<Regex> = OnceLock::new();

fn key_regex() -> &'static Regex {
    KEY_PATTERN.get_or_init(|| {
        Regex::new(r"^[a-z0-9][a-z0-9_-]*(/[a-z0-9][a-z0-9_.-]*)*$")
            .expect("media key regex is valid")
    })
}

/// Validate that `key` is a safe relative path of lowercase segments without path traversal.
pub fn check_key(key: &str) -> Result<&str, CryptoError> {
    if key.len() > MAX_KEY_LENGTH
        || key.contains("..")
        || key.contains('\\')
        || !key_regex().is_match(key)
    {
        return Err(CryptoError::InvalidMediaKey);
    }
    Ok(key)
}

/// Port for storing and retrieving raw clinical media bytes by validated key.
#[async_trait]
pub trait MediaStorage: Send + Sync {
    async fn put(&self, key: &str, data: &[u8]) -> Result<(), CryptoError>;
    async fn get(&self, key: &str) -> Result<Vec<u8>, CryptoError>;
    async fn exists(&self, key: &str) -> Result<bool, CryptoError>;
    async fn delete(&self, key: &str) -> Result<(), CryptoError>;
}

/// Local filesystem volume adapter storing objects under `root` (e.g. `<data_dir>/media`).
///
/// Blocking disk I/O runs on Tokio's blocking pool so the async runtime is never stalled.
#[derive(Debug, Clone)]
pub struct LocalVolumeMediaStorage {
    root: PathBuf,
}

impl LocalVolumeMediaStorage {
    /// Create storage rooted at `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Create storage under `<data_dir>/media`.
    pub fn from_data_dir(data_dir: impl AsRef<Path>) -> Self {
        Self {
            root: data_dir.as_ref().join(DEFAULT_MEDIA_SUBDIR),
        }
    }

    /// Root directory of this media store.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolve a validated key under `self.root` and guard against path/symlink traversal.
    fn resolve_path(&self, key: &str, create_root: bool) -> Result<PathBuf, CryptoError> {
        let checked = check_key(key)?;

        if create_root {
            fs::create_dir_all(&self.root)?;
        }

        let base = if self.root.exists() {
            fs::canonicalize(&self.root)?
        } else {
            self.root.clone()
        };

        let mut target = base.clone();
        for segment in checked.split('/') {
            target.push(segment);
        }

        // Guard against symlink escapes along any existing ancestor or the target itself.
        if base.is_absolute() && self.root.exists() {
            let mut probe = target.as_path();
            while !probe.exists() {
                match probe.parent() {
                    Some(parent) => probe = parent,
                    None => break,
                }
            }
            if probe.exists() {
                let canonical_probe = fs::canonicalize(probe)?;
                if !canonical_probe.starts_with(&base) {
                    return Err(CryptoError::InvalidMediaKey);
                }
            }
        }

        if !target.starts_with(&base) {
            return Err(CryptoError::InvalidMediaKey);
        }

        Ok(target)
    }
}

#[async_trait]
impl MediaStorage for LocalVolumeMediaStorage {
    async fn put(&self, key: &str, data: &[u8]) -> Result<(), CryptoError> {
        let storage = self.clone();
        let key_owned = key.to_string();
        let bytes = data.to_vec();

        tokio::task::spawn_blocking(move || -> Result<(), CryptoError> {
            let path = storage.resolve_path(&key_owned, true)?;
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
                // Re-verify parent after creation against symlink traversal.
                let canonical_root = fs::canonicalize(&storage.root)?;
                let canonical_parent = fs::canonicalize(parent)?;
                if !canonical_parent.starts_with(&canonical_root) {
                    return Err(CryptoError::InvalidMediaKey);
                }
            }

            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or(CryptoError::InvalidMediaKey)?;
            let partial = path.with_file_name(format!("{file_name}.{}.part", Uuid::new_v4().simple()));

            if let Err(err) = fs::write(&partial, &bytes) {
                let _ = fs::remove_file(&partial);
                return Err(CryptoError::Io(err));
            }
            if let Err(err) = fs::rename(&partial, &path) {
                let _ = fs::remove_file(&partial);
                return Err(CryptoError::Io(err));
            }
            Ok(())
        })
        .await
        .map_err(|err| CryptoError::Io(std::io::Error::other(err.to_string())))?
    }

    async fn get(&self, key: &str) -> Result<Vec<u8>, CryptoError> {
        let storage = self.clone();
        let key_owned = key.to_string();

        tokio::task::spawn_blocking(move || -> Result<Vec<u8>, CryptoError> {
            let path = storage.resolve_path(&key_owned, false)?;
            match fs::read(&path) {
                Ok(bytes) => Ok(bytes),
                Err(err) if err.kind() == ErrorKind::NotFound => {
                    Err(CryptoError::MediaNotFound(key_owned))
                }
                Err(err) => Err(CryptoError::Io(err)),
            }
        })
        .await
        .map_err(|err| CryptoError::Io(std::io::Error::other(err.to_string())))?
    }

    async fn exists(&self, key: &str) -> Result<bool, CryptoError> {
        let storage = self.clone();
        let key_owned = key.to_string();

        tokio::task::spawn_blocking(move || -> Result<bool, CryptoError> {
            let path = storage.resolve_path(&key_owned, false)?;
            Ok(path.is_file())
        })
        .await
        .map_err(|err| CryptoError::Io(std::io::Error::other(err.to_string())))?
    }

    async fn delete(&self, key: &str) -> Result<(), CryptoError> {
        let storage = self.clone();
        let key_owned = key.to_string();

        tokio::task::spawn_blocking(move || -> Result<(), CryptoError> {
            let path = storage.resolve_path(&key_owned, false)?;
            match fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
                Err(err) => Err(CryptoError::Io(err)),
            }
        })
        .await
        .map_err(|err| CryptoError::Io(std::io::Error::other(err.to_string())))?
    }
}

/// In-memory `MediaStorage` implementation holding objects in a `RwLock<HashMap>`.
#[derive(Debug, Default)]
pub struct InMemoryMediaStorage {
    objects: RwLock<HashMap<String, Vec<u8>>>,
}

impl InMemoryMediaStorage {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl MediaStorage for InMemoryMediaStorage {
    async fn put(&self, key: &str, data: &[u8]) -> Result<(), CryptoError> {
        let checked = check_key(key)?.to_string();
        let mut guard = self
            .objects
            .write()
            .map_err(|_| CryptoError::Io(std::io::Error::other("media store lock poisoned")))?;
        guard.insert(checked, data.to_vec());
        Ok(())
    }

    async fn get(&self, key: &str) -> Result<Vec<u8>, CryptoError> {
        let checked = check_key(key)?;
        let guard = self
            .objects
            .read()
            .map_err(|_| CryptoError::Io(std::io::Error::other("media store lock poisoned")))?;
        guard
            .get(checked)
            .cloned()
            .ok_or_else(|| CryptoError::MediaNotFound(checked.to_string()))
    }

    async fn exists(&self, key: &str) -> Result<bool, CryptoError> {
        let checked = check_key(key)?;
        let guard = self
            .objects
            .read()
            .map_err(|_| CryptoError::Io(std::io::Error::other("media store lock poisoned")))?;
        Ok(guard.contains_key(checked))
    }

    async fn delete(&self, key: &str) -> Result<(), CryptoError> {
        let checked = check_key(key)?;
        let mut guard = self
            .objects
            .write()
            .map_err(|_| CryptoError::Io(std::io::Error::other("media store lock poisoned")))?;
        guard.remove(checked);
        Ok(())
    }
}
