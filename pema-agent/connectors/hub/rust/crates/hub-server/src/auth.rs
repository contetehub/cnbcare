use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use axum::extract::{OriginalUri, Request, State};
use axum::http::header::{AUTHORIZATION, COOKIE};
use axum::http::{HeaderMap, HeaderValue, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use hub_proto::{
    verify_connector, verify_hub_internal, ConnectorKind, CONNECTOR_HEADER, HUB_SIGNATURE_HEADER,
    HUB_TIMESTAMP_HEADER, SIGNATURE_HEADER, TIMESTAMP_HEADER,
};
use sha2::{Digest, Sha256};

use crate::error::AdminApiError;

const ADMIN_CACHE_TTL: Duration = Duration::from_secs(30);
const ADMIN_CACHE_MAX_ENTRIES: usize = 512;
const ADMIN_CHECK_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
struct CachedAdmin {
    email: String,
    allowed: bool,
    cached_at: Instant,
}

#[derive(Clone)]
pub struct AdminAuth {
    me_url: String,
    http: reqwest::Client,
    cache: Arc<RwLock<HashMap<String, CachedAdmin>>>,
}

impl AdminAuth {
    pub fn new(agent_url: &str) -> anyhow::Result<Self> {
        let me_url = format!("{}/v1/plugins/web/me", agent_url.trim_end_matches('/'));
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(ADMIN_CHECK_TIMEOUT)
            .timeout(ADMIN_CHECK_TIMEOUT)
            .build()?;
        Ok(Self {
            me_url,
            http,
            cache: Arc::new(RwLock::new(HashMap::new())),
        })
    }

    pub async fn verify_headers(&self, headers: &HeaderMap) -> Result<String, AdminApiError> {
        let auth = header_str(headers, AUTHORIZATION.as_str()).unwrap_or("");
        let cookie = header_str(headers, COOKIE.as_str()).unwrap_or("");
        if auth.is_empty() && cookie.is_empty() {
            return Err(AdminApiError::unauthorized("Cần đăng nhập."));
        }

        let cache_key = credential_digest(auth, cookie);
        {
            let guard = self.cache.read().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.get(&cache_key) {
                if entry.cached_at.elapsed() < ADMIN_CACHE_TTL {
                    return if entry.allowed {
                        Ok(entry.email.clone())
                    } else {
                        Err(AdminApiError::forbidden("Cần quyền quản trị."))
                    };
                }
            }
        }

        let mut req = self.http.get(&self.me_url);
        if !auth.is_empty() {
            let hv = HeaderValue::from_str(auth)
                .map_err(|_| AdminApiError::unauthorized("Header xác thực không hợp lệ."))?;
            req = req.header(AUTHORIZATION, hv);
        }
        if !cookie.is_empty() {
            let hv = HeaderValue::from_str(cookie)
                .map_err(|_| AdminApiError::unauthorized("Cookie xác thực không hợp lệ."))?;
            req = req.header(COOKIE, hv);
        }

        let resp = req.send().await.map_err(|err| {
            tracing::warn!(%err, "không gọi được agent /v1/plugins/web/me");
            AdminApiError::unavailable("Không kiểm tra được phiên đăng nhập với agent.")
        })?;

        let status = resp.status().as_u16();
        if matches!(status, 401 | 403 | 404) {
            let mut guard = self.cache.write().unwrap_or_else(|e| e.into_inner());
            guard.remove(&cache_key);
            return Err(if status == 403 {
                AdminApiError::forbidden("Cần quyền quản trị.")
            } else {
                AdminApiError::unauthorized("Cần đăng nhập.")
            });
        }
        if status != 200 {
            return Err(AdminApiError::unavailable(
                "Agent trả trạng thái không hợp lệ khi kiểm tra đăng nhập.",
            ));
        }

        let body: serde_json::Value = resp.json().await.map_err(|_| {
            AdminApiError::unavailable("Agent trả dữ liệu đăng nhập không đọc được.")
        })?;
        let Some(obj) = body.as_object() else {
            return Err(AdminApiError::unauthorized("Cần đăng nhập."));
        };

        let identity = obj
            .get("email")
            .or_else(|| obj.get("subject"))
            .or_else(|| obj.get("username"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let Some(email) = identity else {
            return Err(AdminApiError::unauthorized("Cần đăng nhập."));
        };

        let explicit_admin = obj.get("is_admin").and_then(|v| v.as_bool());
        let role_allowed = obj
            .get("role")
            .and_then(|v| v.as_str())
            .map(|r| matches!(r, "admin" | "owner" | "manager" | "operator"));
        let allowed = match (explicit_admin, role_allowed) {
            (Some(false), _) => false,
            (_, Some(false)) => false,
            _ => true,
        };

        {
            let mut guard = self.cache.write().unwrap_or_else(|e| e.into_inner());
            if guard.len() >= ADMIN_CACHE_MAX_ENTRIES {
                guard.retain(|_, v| v.cached_at.elapsed() < ADMIN_CACHE_TTL);
                if guard.len() >= ADMIN_CACHE_MAX_ENTRIES {
                    guard.clear();
                }
            }
            guard.insert(
                cache_key,
                CachedAdmin {
                    email: email.clone(),
                    allowed,
                    cached_at: Instant::now(),
                },
            );
        }

        if !allowed {
            return Err(AdminApiError::forbidden("Cần quyền quản trị."));
        }
        Ok(email)
    }
}

pub async fn require_admin_middleware(
    State(auth): State<AdminAuth>,
    request: Request,
    next: Next,
) -> Response {
    match auth.verify_headers(request.headers()).await {
        Ok(_) => next.run(request).await,
        Err(err) => err.into_response(),
    }
}

pub fn verify_connector_sig(
    key: &str,
    connector: ConnectorKind,
    method: &Method,
    original_uri: &OriginalUri,
    headers: &HeaderMap,
    body: &[u8],
) -> bool {
    verify_connector(
        key,
        connector.as_str(),
        header_str(headers, CONNECTOR_HEADER),
        header_str(headers, TIMESTAMP_HEADER),
        header_str(headers, SIGNATURE_HEADER),
        method.as_str(),
        original_uri.0.path(),
        body,
        hub_proto::now_s(),
    )
}

/// Xác thực HMAC nội bộ dùng `OriginalUri::path_and_query()` gồm cả `?query`.
pub fn verify_internal_sig(
    key: &str,
    method: &Method,
    original_uri: &OriginalUri,
    headers: &HeaderMap,
    body: &[u8],
) -> bool {
    let path_and_query = original_uri
        .0
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or_else(|| original_uri.0.path());
    verify_hub_internal(
        key,
        header_str(headers, HUB_TIMESTAMP_HEADER),
        header_str(headers, HUB_SIGNATURE_HEADER),
        method.as_str(),
        path_and_query,
        body,
        hub_proto::now_s(),
    )
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn credential_digest(auth: &str, cookie: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(auth.as_bytes());
    hasher.update(b"\0");
    hasher.update(cookie.as_bytes());
    hex::encode(hasher.finalize())
}
