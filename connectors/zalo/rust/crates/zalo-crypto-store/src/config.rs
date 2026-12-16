use std::collections::HashMap;
use std::path::PathBuf;

pub const CONNECTOR_NAME_RULE: &str = "abcdefghijklmnopqrstuvwxyz0123456789_-";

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
    pub bridge_dir: PathBuf,
    pub ui_dir: PathBuf,
    pub public_url: String,
    pub rich_text: bool,
    pub poll_timeout_s: u64,
    pub port: u16,
    pub part_pause_s: (f64, f64),
}

impl Config {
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
            data_dir: PathBuf::from(read("ZALO_DATA_DIR", "/data")),
            bridge_dir: PathBuf::from(read("ZALO_BRIDGE_DIR", "/app/bridge")),
            ui_dir: PathBuf::from(read("ZALO_UI_DIR", "/app/ui/dist")),
            public_url: read("PUBLIC_URL", "").trim_end_matches('/').to_string(),
            rich_text,
            poll_timeout_s,
            port,
            part_pause_s: (low, high),
        })
    }
}
