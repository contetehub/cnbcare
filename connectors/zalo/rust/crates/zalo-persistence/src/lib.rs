//! Persistence layer and agent outbox client for the Zalo connector:
//! accounts, contacts & group names, friend requests, local media archive, and agent outbox.

pub mod accounts;
pub mod agent_client;
pub mod contacts;
pub mod friends;
pub mod media_archive;

pub use accounts::{
    AccountExistsError, AccountStore, AccountStoreError, ACCOUNT, SECRET, STATE,
};
pub use agent_client::{
    AgentClient, OutboxLimits, FIRST_RETRY_S, IDLE_S, LAST_RETRY_S, MAX_INBOUND_AGE_S, OA_SEEN,
    OUTBOX, PROTOCOL, REQUEST_TIMEOUT_S, TYPING_TIMEOUT_S,
};
pub use contacts::{group_name, ContactBook, GroupNames, CONTACT, GROUP};
pub use friends::{
    auto_accept_round, handle_friend_event, FriendRequests, REQUEST, SWEEP_EVERY_S,
};
pub use media_archive::{
    MediaArchive, ALLOWED_HOST_SUFFIXES, MAX_MEDIA_BYTES, MAX_REDIRECTS, MEDIA, MEDIA_SEEN,
    TIMEOUT_S,
};
