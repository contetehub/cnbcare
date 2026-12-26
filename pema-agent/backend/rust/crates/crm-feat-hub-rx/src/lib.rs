//! National Prescription (Đơn thuốc Quốc gia) feature crate (`crm-feat-hub-rx`).
//!
//! - [`router`]: the five staff routes under `/hub/prescriptions`.
//! - [`internal_router`]: the two signed server-to-server routes, not part of [`router`].

mod portal;
mod reference;
mod router;
mod store;
mod validate;

pub use router::{internal_router, router};
