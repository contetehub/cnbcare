//! Platform settings read from `PEMA_*` environment variables (with optional local `.env` fallback).
//!
//! Mirror 1:1 of `pema.config.env.Settings` (plus auth/proxy knobs from `dashboard_auth.py`).

use std::collections::HashMap;
use std::env;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use thiserror::Error;
use uuid::Uuid;

pub const DEFAULT_CLINIC_NAME: &str = "Pema Clinic";
pub const DEFAULT_DATABASE_URL: &str = "postgres://be_app@localhost:5432/pema";
pub const DEFAULT_MIGRATION_DATABASE_URL: &str = "postgres://postgres@localhost:5432/pema";
pub const DEFAULT_REDIS_URL: &str = "redis://localhost:6379/0";
pub const DEFAULT_HUB_CONNECTOR_INTERNAL_URL: &str = "http://hub-connectors:8090";
pub const DEFAULT_SESSION_ABSOLUTE_DAYS: u32 = 7;
pub const MIN_SESSION_ABSOLUTE_DAYS: u32 = 1;
pub const MAX_SESSION_ABSOLUTE_DAYS: u32 = 30;
pub const MIN_RETENTION_BATCH_SIZE: u32 = 1;
pub const MAX_RETENTION_BATCH_SIZE: u32 = 10_000;

#[derive(Debug, Clone, Error)]
pub enum SettingsError {
    #[error("invalid value for {var}: {reason}")]
    InvalidValue { var: &'static str, reason: String },
}

/// Platform settings for the Pema clinic backend.
#[derive(Clone, PartialEq, Eq)]
pub struct Settings {
    pub environment: String,

    // logging
    pub log_level: String,
    pub log_file_enabled: bool,
    pub log_file_keep_days: u32,
    pub data_dir: PathBuf,

    pub bot_timezone: String,

    // single tenant (ST-A)
    pub clinic_name: String,
    pub clinic_id: Option<Uuid>,

    // databases & cache (SQLAlchemy `postgresql+psycopg://` normalized to `postgres://` for sqlx)
    pub database_url: String,
    pub migration_database_url: String,
    pub redis_url: String,

    // auth & sessions
    pub jwt_secret: Option<String>,
    pub session_cookie_name: String,
    pub session_ttl_minutes: u64,
    pub dashboard_behind_proxy: bool,
    pub trusted_proxies: String,
    pub session_cookie_secure: Option<bool>,
    pub session_absolute_days: u32,

    // external agent bridge (L2 / L3: disabled by default when None/empty)
    pub agent_gateway_public_keys: Option<String>,
    pub agent_events_url: Option<String>,

    // native hub ("Kênh & Liên thông"; `/api/v1/hub-internal/*` answers 404 while the key is None)
    pub hub_internal_key: Option<String>,
    pub hub_connector_internal_url: String,
    pub hub_public_url: String,

    // background runners & retention (Decree 13/2023)
    pub crm_runner_interval_seconds: u64,
    pub retention_interval_seconds: u64,
    pub retention_batch_size: u32,
    pub retention_auth_session_days: u32,
}

impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Settings")
            .field("environment", &self.environment)
            .field("log_level", &self.log_level)
            .field("log_file_enabled", &self.log_file_enabled)
            .field("log_file_keep_days", &self.log_file_keep_days)
            .field("data_dir", &self.data_dir)
            .field("bot_timezone", &self.bot_timezone)
            .field("clinic_name", &self.clinic_name)
            .field("clinic_id", &self.clinic_id)
            .field("database_url", &"[REDACTED_DSN]")
            .field("migration_database_url", &"[REDACTED_DSN]")
            .field("redis_url", &"[REDACTED_DSN]")
            .field(
                "jwt_secret",
                &self.jwt_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("session_cookie_name", &self.session_cookie_name)
            .field("session_ttl_minutes", &self.session_ttl_minutes)
            .field("dashboard_behind_proxy", &self.dashboard_behind_proxy)
            .field("trusted_proxies", &self.trusted_proxies)
            .field("session_cookie_secure", &self.session_cookie_secure)
            .field("session_absolute_days", &self.session_absolute_days)
            .field("agent_gateway_public_keys", &self.agent_gateway_public_keys)
            .field("agent_events_url", &self.agent_events_url)
            .field(
                "hub_internal_key",
                &self.hub_internal_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "hub_connector_internal_url",
                &self.hub_connector_internal_url,
            )
            .field("hub_public_url", &self.hub_public_url)
            .field(
                "crm_runner_interval_seconds",
                &self.crm_runner_interval_seconds,
            )
            .field(
                "retention_interval_seconds",
                &self.retention_interval_seconds,
            )
            .field("retention_batch_size", &self.retention_batch_size)
            .field(
                "retention_auth_session_days",
                &self.retention_auth_session_days,
            )
            .finish()
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            environment: "dev".to_string(),
            log_level: "INFO".to_string(),
            log_file_enabled: false,
            log_file_keep_days: 14,
            data_dir: PathBuf::from(".local/data"),
            bot_timezone: "Asia/Ho_Chi_Minh".to_string(),
            clinic_name: DEFAULT_CLINIC_NAME.to_string(),
            clinic_id: None,
            database_url: DEFAULT_DATABASE_URL.to_string(),
            migration_database_url: DEFAULT_MIGRATION_DATABASE_URL.to_string(),
            redis_url: DEFAULT_REDIS_URL.to_string(),
            jwt_secret: None,
            session_cookie_name: "pema_session".to_string(),
            session_ttl_minutes: 480,
            dashboard_behind_proxy: false,
            trusted_proxies: String::new(),
            session_cookie_secure: None,
            session_absolute_days: DEFAULT_SESSION_ABSOLUTE_DAYS,
            agent_gateway_public_keys: None,
            agent_events_url: None,
            hub_internal_key: None,
            hub_connector_internal_url: DEFAULT_HUB_CONNECTOR_INTERNAL_URL.to_string(),
            hub_public_url: String::new(),
            crm_runner_interval_seconds: 900,
            retention_interval_seconds: 86_400,
            retention_batch_size: 500,
            retention_auth_session_days: 1,
        }
    }
}

impl Settings {
    /// Load settings from process environment variables (`PEMA_*`), falling back to a local `.env`
    /// file if present (process environment variables always take precedence).
    pub fn from_env() -> Result<Self, SettingsError> {
        let dotenv = load_dotenv_file(Path::new(".env"));
        Self::from_lookup(|key| env::var(key).ok().or_else(|| dotenv.get(key).cloned()))
    }

    /// Load settings from a custom key-value lookup function.
    pub fn from_lookup<F>(lookup: F) -> Result<Self, SettingsError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let defaults = Self::default();

        let environment = lookup("PEMA_ENVIRONMENT")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or(defaults.environment);

        let log_level = lookup("PEMA_LOG_LEVEL")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or(defaults.log_level);

        let log_file_enabled = match lookup("PEMA_LOG_FILE_ENABLED") {
            Some(v) if !v.trim().is_empty() => parse_bool("PEMA_LOG_FILE_ENABLED", &v)?,
            _ => defaults.log_file_enabled,
        };

        let log_file_keep_days = match lookup("PEMA_LOG_FILE_KEEP_DAYS") {
            Some(v) if !v.trim().is_empty() => parse_u32("PEMA_LOG_FILE_KEEP_DAYS", &v)?,
            _ => defaults.log_file_keep_days,
        };

        let data_dir = lookup("PEMA_DATA_DIR")
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or(defaults.data_dir);

        let bot_timezone = lookup("PEMA_BOT_TIMEZONE")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or(defaults.bot_timezone);

        // Empty or whitespace-only PEMA_CLINIC_NAME falls back to "Pema Clinic" (matches env.py).
        let clinic_name = lookup("PEMA_CLINIC_NAME")
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or(defaults.clinic_name);

        // Empty or whitespace-only PEMA_CLINIC_ID means unset (read from DB).
        let clinic_id = match lookup("PEMA_CLINIC_ID") {
            Some(v) if !v.trim().is_empty() => {
                let parsed = Uuid::parse_str(v.trim()).map_err(|e| SettingsError::InvalidValue {
                    var: "PEMA_CLINIC_ID",
                    reason: e.to_string(),
                })?;
                Some(parsed)
            }
            _ => None,
        };

        let database_url = normalize_postgres_url(
            &lookup("PEMA_DATABASE_URL")
                .filter(|v| !v.trim().is_empty())
                .unwrap_or(defaults.database_url),
        );

        let migration_database_url = normalize_postgres_url(
            &lookup("PEMA_MIGRATION_DATABASE_URL")
                .filter(|v| !v.trim().is_empty())
                .unwrap_or(defaults.migration_database_url),
        );

        let redis_url = lookup("PEMA_REDIS_URL")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or(defaults.redis_url);

        let jwt_secret = lookup("PEMA_JWT_SECRET").filter(|v| !v.trim().is_empty());

        let session_cookie_name = lookup("PEMA_SESSION_COOKIE_NAME")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or(defaults.session_cookie_name);

        let session_ttl_minutes = match lookup("PEMA_SESSION_TTL_MINUTES") {
            Some(v) if !v.trim().is_empty() => parse_u64("PEMA_SESSION_TTL_MINUTES", &v)?,
            _ => defaults.session_ttl_minutes,
        };

        let dashboard_behind_proxy = match lookup("PEMA_DASHBOARD_BEHIND_PROXY") {
            Some(v) if !v.trim().is_empty() => parse_bool("PEMA_DASHBOARD_BEHIND_PROXY", &v)?,
            _ => defaults.dashboard_behind_proxy,
        };

        let trusted_proxies = lookup("PEMA_TRUSTED_PROXIES").unwrap_or(defaults.trusted_proxies);

        let session_cookie_secure = match lookup("PEMA_SESSION_COOKIE_SECURE") {
            Some(v) if !v.trim().is_empty() => Some(parse_bool("PEMA_SESSION_COOKIE_SECURE", &v)?),
            _ => None,
        };

        let session_absolute_days = match lookup("PEMA_SESSION_ABSOLUTE_DAYS") {
            Some(v) if !v.trim().is_empty() => {
                let days = parse_u32("PEMA_SESSION_ABSOLUTE_DAYS", &v)?;
                if !(MIN_SESSION_ABSOLUTE_DAYS..=MAX_SESSION_ABSOLUTE_DAYS).contains(&days) {
                    return Err(SettingsError::InvalidValue {
                        var: "PEMA_SESSION_ABSOLUTE_DAYS",
                        reason: format!(
                            "must be between {MIN_SESSION_ABSOLUTE_DAYS} and {MAX_SESSION_ABSOLUTE_DAYS}, got {days}"
                        ),
                    });
                }
                days
            }
            _ => defaults.session_absolute_days,
        };

        let agent_gateway_public_keys = lookup("PEMA_AGENT_GATEWAY_PUBLIC_KEYS")
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());

        let agent_events_url = lookup("PEMA_AGENT_EVENTS_URL")
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());

        let hub_internal_key = lookup("PEMA_HUB_INTERNAL_KEY")
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());

        // Both hub URLs are kept without a trailing slash, so callers append `/path`.
        let hub_connector_internal_url = lookup("PEMA_HUB_CONNECTOR_INTERNAL_URL")
            .map(|v| v.trim().trim_end_matches('/').to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or(defaults.hub_connector_internal_url);

        let hub_public_url = lookup("PEMA_HUB_PUBLIC_URL")
            .map(|v| v.trim().trim_end_matches('/').to_string())
            .unwrap_or(defaults.hub_public_url);

        let crm_runner_interval_seconds = match lookup("PEMA_CRM_RUNNER_INTERVAL_SECONDS") {
            Some(v) if !v.trim().is_empty() => {
                parse_u64("PEMA_CRM_RUNNER_INTERVAL_SECONDS", &v)?
            }
            _ => defaults.crm_runner_interval_seconds,
        };

        let retention_interval_seconds = match lookup("PEMA_RETENTION_INTERVAL_SECONDS") {
            Some(v) if !v.trim().is_empty() => parse_u64("PEMA_RETENTION_INTERVAL_SECONDS", &v)?,
            _ => defaults.retention_interval_seconds,
        };

        let retention_batch_size = match lookup("PEMA_RETENTION_BATCH_SIZE") {
            Some(v) if !v.trim().is_empty() => {
                let batch = parse_u32("PEMA_RETENTION_BATCH_SIZE", &v)?;
                if !(MIN_RETENTION_BATCH_SIZE..=MAX_RETENTION_BATCH_SIZE).contains(&batch) {
                    return Err(SettingsError::InvalidValue {
                        var: "PEMA_RETENTION_BATCH_SIZE",
                        reason: format!(
                            "must be between {MIN_RETENTION_BATCH_SIZE} and {MAX_RETENTION_BATCH_SIZE}, got {batch}"
                        ),
                    });
                }
                batch
            }
            _ => defaults.retention_batch_size,
        };

        let retention_auth_session_days = match lookup("PEMA_RETENTION_AUTH_SESSION_DAYS") {
            Some(v) if !v.trim().is_empty() => {
                parse_u32("PEMA_RETENTION_AUTH_SESSION_DAYS", &v)?
            }
            _ => defaults.retention_auth_session_days,
        };

        Ok(Self {
            environment,
            log_level,
            log_file_enabled,
            log_file_keep_days,
            data_dir,
            bot_timezone,
            clinic_name,
            clinic_id,
            database_url,
            migration_database_url,
            redis_url,
            jwt_secret,
            session_cookie_name,
            session_ttl_minutes,
            dashboard_behind_proxy,
            trusted_proxies,
            session_cookie_secure,
            session_absolute_days,
            agent_gateway_public_keys,
            agent_events_url,
            hub_internal_key,
            hub_connector_internal_url,
            hub_public_url,
            crm_runner_interval_seconds,
            retention_interval_seconds,
            retention_batch_size,
            retention_auth_session_days,
        })
    }

    /// Directory where log files are written (`data_dir/logs`).
    pub fn log_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    /// Whether session cookies carry the `Secure` flag (`true` outside `dev` unless overridden).
    pub fn cookie_secure(&self) -> bool {
        self.session_cookie_secure
            .unwrap_or_else(|| self.environment != "dev")
    }

    /// Parsed Ed25519 base64url public keys for `/api/v1/agent-gateway` (L2: empty = 404).
    pub fn parsed_agent_gateway_public_keys(&self) -> Vec<String> {
        self.agent_gateway_public_keys
            .as_deref()
            .map(|raw| {
                raw.split(',')
                    .map(str::trim)
                    .filter(|part| !part.is_empty())
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Whether `/api/v1/agent-gateway` is enabled (L2: false by default).
    pub fn agent_gateway_enabled(&self) -> bool {
        !self.parsed_agent_gateway_public_keys().is_empty()
    }

    /// Whether outbound agent event delivery is enabled (L3: false by default).
    pub fn agent_events_enabled(&self) -> bool {
        self.agent_events_url
            .as_deref()
            .is_some_and(|u| !u.trim().is_empty())
    }
}

/// Normalize SQLAlchemy-style PostgreSQL URLs (`postgresql+psycopg://`, `postgresql+asyncpg://`,
/// `postgresql+psycopg2://`, `postgresql://`) to `postgres://` for `sqlx`.
pub fn normalize_postgres_url(url: &str) -> String {
    let trimmed = url.trim();
    for prefix in [
        "postgresql+psycopg://",
        "postgresql+psycopg2://",
        "postgresql+asyncpg://",
        "postgresql://",
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return format!("postgres://{rest}");
        }
    }
    trimmed.to_string()
}

fn parse_bool(var: &'static str, raw: &str) -> Result<bool, SettingsError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "t" | "yes" | "y" | "on" => Ok(true),
        "0" | "false" | "f" | "no" | "n" | "off" => Ok(false),
        other => Err(SettingsError::InvalidValue {
            var,
            reason: format!("expected boolean, got '{other}'"),
        }),
    }
}

fn parse_u32(var: &'static str, raw: &str) -> Result<u32, SettingsError> {
    raw.trim()
        .parse::<u32>()
        .map_err(|e| SettingsError::InvalidValue {
            var,
            reason: e.to_string(),
        })
}

fn parse_u64(var: &'static str, raw: &str) -> Result<u64, SettingsError> {
    raw.trim()
        .parse::<u64>()
        .map_err(|e| SettingsError::InvalidValue {
            var,
            reason: e.to_string(),
        })
}

fn load_dotenv_file(path: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(contents) = fs::read_to_string(path) else {
        return map;
    };
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let line = trimmed.strip_prefix("export ").unwrap_or(trimmed);
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        let val = val.trim();
        let unquoted = if (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
            || (val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2)
        {
            &val[1..val.len() - 1]
        } else {
            val
        };
        map.insert(key.to_string(), unquoted.to_string());
    }
    map
}
