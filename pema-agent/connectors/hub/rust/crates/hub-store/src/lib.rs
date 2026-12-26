//! PostgreSQL store of the Pancake/Facebook and TikTok connectors.
#![forbid(unsafe_code)]

mod accounts;
mod attempts;
mod error;
mod hooks;
mod media;
mod migrate;
mod outbox;
mod seal;
mod store;
mod threads;
mod types;

pub use error::{StoreError, StoreResult};
pub use migrate::bootstrap_and_migrate;
pub use store::HubStore;
pub use types::{
    Accepted, AttemptOutcome, AttemptStart, HookEvent, HookJob, NewDelivery, NewPart,
    ProviderConfig, StoredAccount, WindowStats,
};
