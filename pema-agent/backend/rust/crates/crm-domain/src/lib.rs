//! Pure CRM domain business logic (0 internal crate dependencies, 0 database code).
//!
//! 1:1 Rust port of the clinic pure domain modules from `pema/clinic/`:
//! - [`finance`]: PB02 procedure fees, `Decimal` revenue split, period close checks, reconciliation CSV.
//! - [`orders`]: catalog validation, accent-insensitive search, canonical SHA-256 hash, line/order totals.
//! - [`appointments`]: working hours, reception status transitions, patient/doctor/room conflict checks.
//! - [`profile`]: patient lifecycle stage, expected next visit, overdue days, and risk classification.
//! - [`phone`]: Vietnamese phone number normalization.

pub mod appointments;
pub mod error;
pub mod finance;
pub mod orders;
pub mod phone;
pub mod profile;

pub use error::{DomainError, DomainErrorCode, DomainResult};
