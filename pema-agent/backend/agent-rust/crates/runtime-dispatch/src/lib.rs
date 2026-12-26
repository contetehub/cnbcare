//! Runtime message dispatch, channel hub, proactive outbox, live agent/SSE streaming,
//! and recent activity queries for the pure-Rust CNB Agent runtime.

pub mod activity;
pub mod channel_hub;
pub mod delegate;
pub mod dispatcher;
pub mod ingress;
pub mod live;
pub mod proactive;

pub use activity::{
    normalize_search, Activity, MessageRow, Page, RecentActivity, SessionDetail, SessionSummary,
    TraceEventRow, TurnDetail, TurnSummary, UsageDay, UsageReport, MAX_DAYS, MAX_PAGE, PAGE_SIZE,
    SEARCH_CHARS,
};
pub use channel_hub::{
    is_skip, ChannelHub, ChannelHubBuilder, ChannelStatus, ChannelsProvider, DeliverySettings,
    FailureReplyProvider, HeardHook, ObserversProvider, RefreshHook, CLOSE_GRACE_S,
    MAX_ERROR_CHARS, MAX_INBOUND_CHARS, OBSERVER_TIMEOUT_S, RESERVED_CHANNELS, SKIP_REPLY,
};
pub use delegate::{
    NestedTurnDelegator, DELEGATE_SOFT_RATIO, MAX_DELEGATIONS_PER_TURN, MIN_DELEGATE_S,
    PARENT_RESERVE_S,
};
pub use dispatcher::{
    check_token_budget, local_day_start, BeforeTurnHook, BudgetSpentError, DispatchSettings,
    Dispatcher, DispatcherBuilder, FinishedListener, OverBudgetHook,
    CLOSE_GRACE_S as DISPATCHER_CLOSE_GRACE_S, TYPING_KEEP,
};
pub use ingress::{
    extract_metadata_map, extract_reply, is_finished, is_open_delivery, is_proactive,
    is_proactive_metadata, strip_nul, DeliveryOutcome, DeliveryStatus, HeldSessionLock,
    InMemoryIngressStore, InMemoryLockGuard, InMemorySessionLocks, IngressBackend, IngressStatus,
    PostgresSessionLockAdapter, SessionLockProvider, TurnReply, DELIVERY_FAILED, DELIVERY_PENDING,
    DELIVERY_SENDING, DELIVERY_SENT, DELIVERY_SKIPPED, MAX_DELIVERY_ERROR, STATUS_DEAD,
    STATUS_DONE, STATUS_FAILED, STATUS_PROCESSING, STATUS_QUEUED,
};
pub use live::{
    build_chat_sse_stream, ActiveTurnInfo, LiveAgent, LiveAgentSnapshot, LiveTurnTracker,
    SnapshotBuilder, StreamEvent, StreamObserver, StreamReceiver, StreamWatcher, VersionSource,
    DEFAULT_HEARTBEAT_S,
};
pub use proactive::{
    DispatcherOutbox, ProactiveService, DEFAULT_DELIVERY_TIMEOUT_S, DEFAULT_POLL_S,
    DEFAULT_TURN_TIMEOUT_S,
};
