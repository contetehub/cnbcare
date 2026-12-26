use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{bail, Context};
use hub_proto::ConnectorKind;

pub const DEFAULT_LISTEN_ADDR: &str = "0.0.0.0:8090";
pub const DEFAULT_AGENT_URL: &str = "http://agent:8088";
pub const DEFAULT_CALLBACK_URL: &str = "http://hub-connectors:8090";
pub const DEFAULT_HEALTHCHECK_URL: &str = "http://127.0.0.1:8090/health";

#[derive(Debug, Clone)]
pub struct Config {
    pub listen_addr: SocketAddr,
    pub database_url: String,
    pub secret_key: String,
    pub internal_key: String,
    pub agent_url: String,
    pub callback_url: String,
    pub pancake_connector_key: String,
    pub tiktok_connector_key: String,
    pub ui_dir: PathBuf,
    pub public_url: String,
}

#[derive(Debug, Clone)]
pub struct MigrateConfig {
    pub migration_database_url: String,
    pub app_password: String,
}

impl MigrateConfig {
    pub fn from_env() -> anyhow::Result<Self> {
        let migration_database_url = required_env("HUB_MIGRATION_DATABASE_URL")?;
        let app_password = required_env("HUB_CONN_APP_PASSWORD")?;
        Ok(Self {
            migration_database_url,
            app_password,
        })
    }
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let listen_addr = parse_listen_addr()?;
        let database_url = required_env("HUB_DATABASE_URL")?;
        let secret_key = optional_env("HUB_SECRET_KEY");
        let internal_key = optional_env("PEMA_HUB_INTERNAL_KEY");
        let agent_url = env_or("AGENT_URL", DEFAULT_AGENT_URL)
            .trim_end_matches('/')
            .to_string();
        let callback_url = env_or("CALLBACK_URL", DEFAULT_CALLBACK_URL)
            .trim_end_matches('/')
            .to_string();
        let pancake_connector_key = optional_env("PANCAKE_CONNECTOR_KEY");
        let tiktok_connector_key = optional_env("TIKTOK_CONNECTOR_KEY");
        let ui_dir = resolve_ui_dir();
        let public_url = optional_env_any(&["HUB_PUBLIC_URL", "PUBLIC_URL"]);

        Ok(Self {
            listen_addr,
            database_url,
            secret_key,
            internal_key,
            agent_url,
            callback_url,
            pancake_connector_key,
            tiktok_connector_key,
            ui_dir,
            public_url,
        })
    }

    pub fn connector_key(&self, kind: ConnectorKind) -> &str {
        match kind {
            ConnectorKind::Pancake => &self.pancake_connector_key,
            ConnectorKind::Tiktok => &self.tiktok_connector_key,
        }
    }

    pub fn callback_url_for(&self, kind: ConnectorKind) -> String {
        format!("{}/{}", self.callback_url, kind.as_str())
    }
}

fn required_env(name: &str) -> anyhow::Result<String> {
    let val = optional_env(name);
    if val.is_empty() {
        bail!("biến môi trường {name} chưa được cấu hình");
    }
    Ok(val)
}

fn optional_env(name: &str) -> String {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .unwrap_or_default()
}

fn optional_env_any(names: &[&str]) -> String {
    for name in names {
        let val = optional_env(name);
        if !val.is_empty() {
            return val;
        }
    }
    String::new()
}

fn env_or(name: &str, default: &str) -> String {
    let val = optional_env(name);
    if val.is_empty() {
        default.to_string()
    } else {
        val
    }
}

fn parse_listen_addr() -> anyhow::Result<SocketAddr> {
    let raw = optional_env("HUB_LISTEN_ADDR");
    if !raw.is_empty() {
        return raw
            .parse::<SocketAddr>()
            .with_context(|| format!("HUB_LISTEN_ADDR không hợp lệ: {raw}"));
    }
    let port = optional_env("PORT");
    if !port.is_empty() {
        let addr = format!("0.0.0.0:{port}");
        return addr
            .parse::<SocketAddr>()
            .with_context(|| format!("PORT không hợp lệ: {port}"));
    }
    DEFAULT_LISTEN_ADDR
        .parse::<SocketAddr>()
        .context("địa chỉ lắng nghe mặc định không hợp lệ")
}

fn resolve_ui_dir() -> PathBuf {
    let explicit = optional_env("HUB_UI_DIR");
    if !explicit.is_empty() {
        return PathBuf::from(explicit);
    }
    for candidate in ["/app/ui/dist", "/app/ui", "./ui/dist"] {
        let path = PathBuf::from(candidate);
        if path.is_dir() {
            return path;
        }
    }
    PathBuf::from("/app/ui")
}
