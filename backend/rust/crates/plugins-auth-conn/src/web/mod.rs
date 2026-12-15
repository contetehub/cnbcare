//! The `web` plugin: dashboard sign-in, HS256 JWT authentication (`admin`, `chat`),
//! and chat API keys (`pak_<id>_<secret>`, scope `chat`).

pub mod routes;
pub mod tokens;
pub mod users;

use std::sync::Arc;

use agent_proto::{AgentPlugin, Authenticator, PluginBundle, PluginContext, Principal};
use async_trait::async_trait;
use chrono::Duration;
use serde_json::Value;
use tracing::warn;

pub use users::{
    hash_password, normal_email, password_matches, ApiKey, Directory, User, API_KEY_TOKEN_PREFIX,
};

/// `Authenticator` implementation for `pak_*` API keys and HS256 dashboard JWTs.
pub struct WebAuthenticator {
    directory: Arc<Directory>,
}

impl WebAuthenticator {
    pub fn new(directory: Arc<Directory>) -> Self {
        Self { directory }
    }
}

#[async_trait]
impl Authenticator for WebAuthenticator {
    async fn authenticate(&self, bearer_token: &str) -> Option<Principal> {
        if bearer_token.starts_with(API_KEY_TOKEN_PREFIX) {
            return match self.directory.api_key_principal(bearer_token).await {
                Ok(found) => found,
                Err(err) => {
                    warn!(error = %err, "failed to authenticate API key");
                    None
                }
            };
        }

        if bearer_token.matches('.').count() != 2 {
            return None;
        }

        match self.directory.authenticate_jwt(bearer_token).await {
            Ok(Some(user)) => Some(Principal {
                subject: user.email,
                scopes: vec!["admin".to_string(), "chat".to_string()],
            }),
            Ok(None) => None,
            Err(err) => {
                warn!(error = %err, "failed to authenticate web JWT");
                None
            }
        }
    }
}

/// Pure-Rust `web` plugin implementing `agent_proto::AgentPlugin`.
#[derive(Debug, Default, Clone, Copy)]
pub struct WebPlugin;

impl WebPlugin {
    pub fn new() -> Self {
        Self
    }
}

fn resolve_token_hours(config: &serde_json::Map<String, Value>) -> i64 {
    let raw = match config.get("token_hours") {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    };
    let hours = match raw {
        Some(h) if h > 0 => h,
        _ => 12,
    };
    hours.clamp(1, 720)
}

#[async_trait]
impl AgentPlugin for WebPlugin {
    fn name(&self) -> &str {
        "web"
    }

    async fn register(&self, ctx: PluginContext) -> anyhow::Result<PluginBundle> {
        let lifetime = Duration::hours(resolve_token_hours(&ctx.config));
        let directory = Arc::new(Directory::new(ctx));

        let mut bundle = PluginBundle::default();
        bundle
            .authenticators
            .push(Arc::new(WebAuthenticator::new(directory.clone())));
        bundle.admin_routes = Some(routes::admin_routes(directory.clone(), lifetime));
        bundle.hook_routes = Some(routes::public_routes(directory, lifetime));
        Ok(bundle)
    }
}
