use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;

pub const CONNECTOR_NAME_RULE: &str = "abcdefghijklmnopqrstuvwxyz0123456789_-";

/// How long a handled OA webhook message stays known, so a second copy is not handled again.
/// Longer than the largest `ZALO_OA_WEBHOOK_MAX_AGE_S` plus the allowed clock skew.
pub const OA_SEEN_KEEP_S: u64 = 25 * 3600;
const MAX_OA_WEBHOOK_AGE_S: u64 = 24 * 3600;

#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct ConfigError(pub String);

#[derive(Debug, Clone)]
pub struct Config {
    pub agent_url: String,
    pub callback_url: String,
    pub connector_name: String,
    pub connector_key: String,
    pub secret_key: String,
    pub data_dir: PathBuf,
    pub shared_media_dir: PathBuf,
    pub bridge_dir: PathBuf,
    pub ui_dir: PathBuf,
    pub public_url: String,
    pub rich_text: bool,
    pub poll_timeout_s: u64,
    pub bind_addr: IpAddr,
    pub port: u16,
    pub part_pause_s: (f64, f64),
    pub headless: bool,
    pub internal_secret: Option<String>,
    /// Largest attachment of an inbound OA message written to the shared folder.
    pub inbound_media_max_bytes: u64,
    /// Files this service wrote to the shared folder are deleted after this many seconds.
    pub shared_media_keep_s: u64,
    /// A signed OA webhook older than this is refused.
    pub oa_webhook_max_age_s: u64,
    /// Outbox rows older than this are dropped.
    pub outbox_max_age_s: u64,
    /// Outbox rows beyond this count are dropped, oldest first.
    pub outbox_max_rows: u64,
}

impl Config {
    /// The bridge posts its events to 127.0.0.1 and the health check asks there too.
    pub fn reachable_on_loopback(&self) -> bool {
        self.bind_addr.is_unspecified() || self.bind_addr == IpAddr::V4(Ipv4Addr::LOCALHOST)
    }

    pub fn from_env() -> Result<Self, ConfigError> {
        let env: HashMap<String, String> = std::env::vars().collect();
        Self::from_map(&env)
    }

    pub fn from_map(env: &HashMap<String, String>) -> Result<Self, ConfigError> {
        let read = |name: &str, default: &str| -> String {
            match env.get(name) {
                Some(v) if !v.is_empty() => v.trim().to_string(),
                _ => default.trim().to_string(),
            }
        };

        let secret_key = read("ZALO_SECRET_KEY", "");
        if secret_key.is_empty() {
            return Err(ConfigError(
                "ZALO_SECRET_KEY is not set: it seals the bot tokens and logins in the store"
                    .to_string(),
            ));
        }

        let connector_name = read("CONNECTOR_NAME", "zalo");
        if connector_name.is_empty()
            || connector_name.len() > 32
            || !connector_name
                .bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
        {
            return Err(ConfigError(
                "CONNECTOR_NAME has 1 to 32 characters of a-z, 0-9, '_' and '-'".to_string(),
            ));
        }

        let port_raw = read("PORT", "8089");
        let port = port_raw
            .parse::<u16>()
            .map_err(|_| ConfigError(format!("PORT is not a valid port number: {port_raw}")))?;

        let bind_raw = read("ZALO_BIND_ADDR", "0.0.0.0");
        let bind_addr = bind_raw.parse::<IpAddr>().map_err(|_| {
            ConfigError(format!(
                "ZALO_BIND_ADDR is not an IP address (for example 0.0.0.0 or 127.0.0.1): {bind_raw}"
            ))
        })?;

        let whole = |name: &str, default: u64, min: u64, max: u64| -> Result<u64, ConfigError> {
            read(name, &default.to_string())
                .parse::<u64>()
                .ok()
                .filter(|value| (min..=max).contains(value))
                .ok_or_else(|| {
                    ConfigError(format!("{name} must be a whole number from {min} to {max}"))
                })
        };
        let inbound_media_max_mb = whole("ZALO_INBOUND_MEDIA_MAX_MB", 25, 1, 50)?;
        let shared_media_keep_days = whole("ZALO_SHARED_MEDIA_KEEP_DAYS", 7, 1, 3650)?;
        let oa_webhook_max_age_s =
            whole("ZALO_OA_WEBHOOK_MAX_AGE_S", 3600, 60, MAX_OA_WEBHOOK_AGE_S)?;
        let outbox_max_age_days = whole("ZALO_OUTBOX_MAX_AGE_DAYS", 7, 1, 365)?;
        let outbox_max_rows = whole("ZALO_OUTBOX_MAX_ROWS", 10_000, 100, 1_000_000)?;

        let poll_raw = read("POLL_TIMEOUT_S", "30");
        let poll = poll_raw.parse::<i64>().map_err(|_| {
            ConfigError(format!("POLL_TIMEOUT_S is not a valid integer: {poll_raw}"))
        })?;
        let poll_timeout_s = poll.clamp(5, 60) as u64;

        let low_raw = read("PART_PAUSE_MIN_S", "10");
        let high_raw = read("PART_PAUSE_MAX_S", "20");
        let low = low_raw.parse::<f64>().map_err(|_| {
            ConfigError(format!(
                "PART_PAUSE_MIN_S is not a valid number: {low_raw}"
            ))
        })?;
        let high = high_raw.parse::<f64>().map_err(|_| {
            ConfigError(format!(
                "PART_PAUSE_MAX_S is not a valid number: {high_raw}"
            ))
        })?;
        if !low.is_finite() || !high.is_finite() || low < 0.0 || high < low {
            return Err(ConfigError(
                "PART_PAUSE_MIN_S and PART_PAUSE_MAX_S need 0 <= min <= max".to_string(),
            ));
        }

        let rich_raw = read("RICH_TEXT", "true").to_ascii_lowercase();
        let rich_text = !matches!(rich_raw.as_str(), "0" | "false" | "no" | "off");

        let data_dir = PathBuf::from(read("ZALO_DATA_DIR", "/data"));
        let shared_media_raw = read("ZALO_SHARED_MEDIA_DIR", "");
        let shared_media_dir = if shared_media_raw.is_empty() {
            data_dir.join("shared_media")
        } else {
            PathBuf::from(shared_media_raw)
        };

        let headless_raw = read("ZALO_HEADLESS", "false").to_ascii_lowercase();
        let headless = match headless_raw.as_str() {
            "1" | "true" | "yes" | "on" => true,
            "" | "0" | "false" | "no" | "off" => false,
            _ => return Err(ConfigError("ZALO_HEADLESS must be true or false".into())),
        };

        let internal_secret_raw = read("ZALO_INTERNAL_SECRET", "");
        let internal_secret = if internal_secret_raw.is_empty() {
            None
        } else if internal_secret_raw.len() < 16 {
            return Err(ConfigError(
                "ZALO_INTERNAL_SECRET must be at least 16 characters when set".into(),
            ));
        } else {
            Some(internal_secret_raw)
        };

        Ok(Self {
            agent_url: read("AGENT_URL", "http://agent:8088")
                .trim_end_matches('/')
                .to_string(),
            callback_url: read("CALLBACK_URL", "http://zalo:8089")
                .trim_end_matches('/')
                .to_string(),
            connector_name,
            connector_key: read("CONNECTOR_KEY", ""),
            secret_key,
            data_dir,
            shared_media_dir,
            bridge_dir: PathBuf::from(read("ZALO_BRIDGE_DIR", "/app/bridge")),
            ui_dir: PathBuf::from(read("ZALO_UI_DIR", "/app/ui/dist")),
            public_url: read("PUBLIC_URL", "").trim_end_matches('/').to_string(),
            rich_text,
            poll_timeout_s,
            bind_addr,
            port,
            part_pause_s: (low, high),
            headless,
            internal_secret,
            inbound_media_max_bytes: inbound_media_max_mb * 1024 * 1024,
            shared_media_keep_s: shared_media_keep_days * 86_400,
            oa_webhook_max_age_s,
            outbox_max_age_s: outbox_max_age_days * 86_400,
            outbox_max_rows,
        })
    }
}
