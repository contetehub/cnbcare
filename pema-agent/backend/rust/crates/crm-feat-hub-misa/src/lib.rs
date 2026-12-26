//! Native hub MISA AMIS Kế toán feature crate (`crm-feat-hub-misa`).
//!
//! - [`router`]: the five staff routes under `/hub/misa/*` (mounted under `/api/v1`).
//! - [`internal_router`]: the two signed server-to-server routes under `/hub-internal/misa/*`,
//!   kept separate from [`router`] so `crm-server` controls mounting explicitly.

#![forbid(unsafe_code)]

mod error;
mod misa_api;
mod router;
mod store;

pub use router::{internal_router, router};
