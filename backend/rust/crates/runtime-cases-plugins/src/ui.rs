//! Plugin browser asset server (`/ui/:plugin/*path`, `plugin_ui.py` port) and dashboard UI
//! descriptor builder (`GET /v1/admin/ui`).
//!
//! Enforces strict path traversal checks (`inside()`), fixed MIME types (so Windows registries
//! never serve `.js` as `text/plain`), immutable long-term caching for Vite `assets/*` and
//! `no-cache` for everything else, and `X-Content-Type-Options: nosniff`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use agent_proto::valid_channel_name;
use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tracing::warn;

use crate::manager::PluginManager;

pub const UI_PREFIX: &str = "/ui";

/// Fixed extension -> Content-Type mapping (matches `plugin_ui.py` `CONTENT_TYPES`).
pub const CONTENT_TYPES: &[(&str, &str)] = &[
    (".html", "text/html; charset=utf-8"),
    (".js", "text/javascript; charset=utf-8"),
    (".mjs", "text/javascript; charset=utf-8"),
    (".css", "text/css; charset=utf-8"),
    (".json", "application/json"),
    (".map", "application/json"),
    (".svg", "image/svg+xml"),
    (".png", "image/png"),
    (".ico", "image/x-icon"),
    (".woff2", "font/woff2"),
    (".woff", "font/woff"),
];

pub fn content_type_for(path: &Path) -> &'static str {
    let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
        return "application/octet-stream";
    };
    let lower = format!(".{}", ext.to_ascii_lowercase());
    CONTENT_TYPES
        .iter()
        .find(|(k, _)| *k == lower)
        .map(|(_, v)| *v)
        .unwrap_or("application/octet-stream")
}

/// Resolves `relative` strictly inside `folder`, returning `None` if it escapes `folder`,
/// contains traversal/drive segments, or does not exist as a regular file.
pub fn inside(folder: &Path, relative: &str) -> Option<PathBuf> {
    let normalized = relative.replace('\\', "/");
    let parts: Vec<&str> = normalized.split('/').collect();
    if parts.is_empty()
        || parts
            .iter()
            .any(|p| p.is_empty() || *p == "." || *p == ".." || p.contains(':'))
    {
        return None;
    }

    let base = fs::canonicalize(folder).ok()?;
    let mut joined = folder.to_path_buf();
    for part in parts {
        joined.push(part);
    }
    let candidate = fs::canonicalize(&joined).ok()?;
    if candidate.starts_with(&base) && candidate.is_file() {
        Some(candidate)
    } else {
        None
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiPluginDescriptor {
    pub name: String,
    pub script: String,
    pub styles: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiDescriptors {
    pub home: Option<String>,
    pub plugins: Vec<UiPluginDescriptor>,
}

/// Serves built static assets for enabled plugins at `/ui/:plugin/*path` and provides
/// `ui_descriptors()` for `GET /v1/admin/ui`.
#[derive(Clone)]
pub struct PluginUi {
    plugins: Arc<PluginManager>,
}

impl PluginUi {
    pub fn new(plugins: Arc<PluginManager>) -> Self {
        Self { plugins }
    }

    /// Builds the payload for `GET /v1/admin/ui`: the dashboard `home` plugin and all enabled
    /// plugins that provide a valid browser `entry` script inside their UI folder.
    pub fn ui_descriptors(&self) -> UiDescriptors {
        let host = self.plugins.host();
        let mut scripts = Vec::new();
        for name in host.enabled() {
            let Some((folder, spec)) = host.ui(&name) else {
                continue;
            };
            let Some(ref entry) = spec.entry else {
                continue;
            };
            if inside(&folder, entry).is_none() {
                continue;
            }
            let styles = spec
                .styles
                .iter()
                .filter(|s| inside(&folder, s).is_some())
                .map(|s| format!("{UI_PREFIX}/{name}/{s}"))
                .collect();
            scripts.push(UiPluginDescriptor {
                name: name.clone(),
                script: format!("{UI_PREFIX}/{name}/{entry}"),
                styles,
            });
        }
        UiDescriptors {
            home: host.home(),
            plugins: scripts,
        }
    }

    /// Handles a `GET` or `HEAD` request for `/ui/:plugin/*rest`.
    pub async fn serve(&self, method: &Method, plugin: &str, rest: &str) -> Response {
        if *method != Method::GET && *method != Method::HEAD {
            return ui_error(StatusCode::METHOD_NOT_ALLOWED, "only GET");
        }
        if !valid_channel_name(plugin) {
            return ui_error(StatusCode::NOT_FOUND, "no such plugin");
        }
        if let Err(err) = self.plugins.refresh(false).await {
            warn!(plugin = plugin, error = %err, "plugin refresh failed before serving UI file");
        }

        let Some((folder, _spec)) = self.plugins.host().ui(plugin) else {
            return ui_error(
                StatusCode::NOT_FOUND,
                "no such plugin or it has no browser files",
            );
        };

        let trimmed = rest.trim_start_matches('/');
        let rel = if trimmed.is_empty() {
            "index.html"
        } else {
            trimmed
        };

        let Some(file_path) = inside(&folder, rel) else {
            if !folder.is_dir() {
                return ui_error(
                    StatusCode::NOT_FOUND,
                    &format!("the browser files of {plugin} are not built (bun run build in its ui)"),
                );
            }
            return ui_error(StatusCode::NOT_FOUND, "no such file");
        };

        let mime = content_type_for(&file_path);
        let cache = if trimmed.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };

        let bytes = match tokio::fs::read(&file_path).await {
            Ok(data) => data,
            Err(_) => return ui_error(StatusCode::NOT_FOUND, "no such file"),
        };

        let len = bytes.len();
        let body = if *method == Method::HEAD {
            Body::empty()
        } else {
            Body::from(bytes)
        };

        let mut resp = Response::new(body);
        *resp.status_mut() = StatusCode::OK;
        let headers = resp.headers_mut();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
        headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        if let Ok(len_val) = HeaderValue::from_str(&len.to_string()) {
            headers.insert(header::CONTENT_LENGTH, len_val);
        }
        resp
    }

    /// Returns a mountable Axum [`Router`] for `/ui` (`GET` & `HEAD` for `/:plugin`, `/:plugin/`,
    /// and `/:plugin/*path`).
    pub fn router(self: &Arc<Self>) -> Router {
        Router::new()
            .route("/:plugin", any(handle_plugin_root))
            .route("/:plugin/", any(handle_plugin_root))
            .route("/:plugin/*path", any(handle_plugin_file))
            .with_state(Arc::clone(self))
    }
}

async fn handle_plugin_root(
    State(ui): State<Arc<PluginUi>>,
    method: Method,
    AxumPath(plugin): AxumPath<String>,
) -> Response {
    ui.serve(&method, &plugin, "").await
}

async fn handle_plugin_file(
    State(ui): State<Arc<PluginUi>>,
    method: Method,
    AxumPath((plugin, path)): AxumPath<(String, String)>,
) -> Response {
    ui.serve(&method, &plugin, &path).await
}

fn ui_error(status: StatusCode, detail: &str) -> Response {
    (status, Json(json!({ "detail": detail }))).into_response()
}
