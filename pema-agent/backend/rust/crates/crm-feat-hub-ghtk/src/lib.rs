//! Native hub GHTK shipping feature crate (`crm-feat-hub-ghtk`).
//!
//! - `routes`: staff API `/hub/ghtk/*`.
//! - `webhook`: public callback `/hub/webhooks/ghtk/:webhook_secret`.
//! - `internal`: signed calls `/hub-internal/ghtk/*`.
//! - `service`: the business rules shared by the three of them.
//! - `carrier`: the GHTK HTTP client. `demo`: fee and label used while no token is stored.

#![forbid(unsafe_code)]

mod carrier;
mod demo;
mod error;
mod internal;
mod model;
mod routes;
mod service;
mod store;
mod webhook;

use axum::Router;
use crm_auth_http::CrmHttpState;

pub use internal::internal_write_router;

/// Staff routes, the GHTK callback and the two read-only internal routes, mounted under `/api/v1`.
///
/// The internal routes that write are NOT here: see [`internal_write_router`].
pub fn router() -> Router<CrmHttpState> {
    Router::new()
        .merge(routes::router())
        .merge(webhook::router())
        .merge(internal::read_router())
}
