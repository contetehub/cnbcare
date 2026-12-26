//! Pre-routing URI normalization service for the Axum HTTP gateway.
//!
//! Strips trailing slashes from non-`/ui` request paths before Axum router
//! matching while preserving the raw wire URI in [`axum::extract::OriginalUri`]
//! (required by HMAC-SHA256 signature verification in `connectors`).

use std::task::{Context, Poll};

use axum::extract::OriginalUri;
use axum::http::uri::PathAndQuery;
use axum::http::{Request, Uri};
use runtime_cases_plugins::UI_PREFIX;
use tower::Service;

/// Tower [`Service`] wrapper that normalizes incoming request URIs before
/// forwarding to the inner Axum [`axum::Router`] without allocating a boxed
/// future.
#[derive(Clone, Debug)]
pub struct NormalizeUriService<S> {
    inner: S,
}

impl<S> NormalizeUriService<S> {
    pub fn new(inner: S) -> Self {
        Self { inner }
    }
}

impl<S, B> Service<Request<B>> for NormalizeUriService<S>
where
    S: Service<Request<B>>,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = S::Future;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, mut req: Request<B>) -> Self::Future {
        normalize_gateway_request_uri(&mut req);
        self.inner.call(req)
    }
}

/// Normalize the request URI for gateway routing:
///
/// 1. Preserve the raw wire URI in [`OriginalUri`] if not already present.
/// 2. Leave `"/"` and paths without a trailing slash untouched.
/// 3. Leave static plugin UI paths (`"/ui"` and `"/ui/..."`) untouched.
/// 4. Strip trailing slashes from all other paths while preserving query,
///    scheme, and authority (HTTP/2 compatibility).
pub fn normalize_gateway_request_uri<B>(req: &mut Request<B>) {
    if req.extensions().get::<OriginalUri>().is_none() {
        let original = OriginalUri(req.uri().clone());
        req.extensions_mut().insert(original);
    }

    let path = req.uri().path();
    if path.len() <= 1 || !path.ends_with('/') {
        return;
    }

    if path == UI_PREFIX
        || path
            .strip_prefix(UI_PREFIX)
            .is_some_and(|rest| rest.starts_with('/'))
    {
        return;
    }

    let trimmed = path.trim_end_matches('/');
    let new_path = if trimmed.is_empty() { "/" } else { trimmed };
    let new_pq_str = match req.uri().query() {
        Some(q) => format!("{new_path}?{q}"),
        None => new_path.to_string(),
    };
    let Ok(new_pq) = new_pq_str.parse::<PathAndQuery>() else {
        return;
    };

    let mut parts = req.uri().clone().into_parts();
    parts.path_and_query = Some(new_pq);
    if let Ok(new_uri) = Uri::from_parts(parts) {
        *req.uri_mut() = new_uri;
    }
}
