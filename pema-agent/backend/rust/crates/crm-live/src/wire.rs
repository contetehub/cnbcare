//! Wire schema, channel naming, access filtering, and errors for CRM live events.
//!
//! Matches `pema_contracts/live.py`, `pema/live/bus.py`, `pema/live/sse.py`,
//! `pema/api/live_access.py`, and `frontend/src/lib/live/live-types.ts`.
//!
//! An event carries only `{ "type": "<event_type>", "id": "<uuid or null>" }` —
//! never patient names, phone numbers, notes, or any other PII.

use std::collections::HashSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

/// Redis pub/sub channel prefix (`pema:live:<clinic_id>`).
pub const CHANNEL_PREFIX: &str = "pema:live";

/// Build the installation pub/sub channel name: `pema:live:<clinic_id>`.
pub fn channel_name(clinic_id: Uuid) -> String {
    format!("{CHANNEL_PREFIX}:{clinic_id}")
}

/// Live event types supported by CRM (matches `pema_contracts.live.LiveEventType`
/// and `frontend/src/lib/live/live-types.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LiveEventType {
    /// A CSKH task was created, resolved, or superseded.
    #[serde(rename = "tasks.changed")]
    TasksChanged,
    /// An appointment was booked, moved, or went through a reception transition.
    #[serde(rename = "appointments.changed")]
    AppointmentsChanged,
}

impl LiveEventType {
    /// All CRM live event types.
    pub const ALL: [LiveEventType; 2] = [
        LiveEventType::TasksChanged,
        LiveEventType::AppointmentsChanged,
    ];

    /// Exact wire string value (`"tasks.changed"` or `"appointments.changed"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            LiveEventType::TasksChanged => "tasks.changed",
            LiveEventType::AppointmentsChanged => "appointments.changed",
        }
    }
}

impl fmt::Display for LiveEventType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Wire payload of one live event, serialized on Redis pub/sub and SSE `data:` frames.
///
/// Exact JSON schema: `{"type":"tasks.changed","id":null}` or
/// `{"type":"appointments.changed","id":"<uuid>"}` — strictly the two keys, nothing else.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveEventWire {
    #[serde(rename = "type")]
    pub event_type: LiveEventType,
    #[serde(default)]
    pub id: Option<Uuid>,
}

impl LiveEventWire {
    /// Create a new wire event for `event_type` and optional entity `id`.
    pub const fn new(event_type: LiveEventType, id: Option<Uuid>) -> Self {
        Self { event_type, id }
    }

    /// Return a copy of this event with `id` cleared to `None` (doctor-scoped / overflow).
    pub const fn without_id(self) -> Self {
        Self {
            event_type: self.event_type,
            id: None,
        }
    }
}

/// Encode a `LiveEventWire` into compact JSON containing strictly `type` and `id`.
pub fn encode_event(event: &LiveEventWire) -> String {
    serde_json::to_string(event).unwrap_or_else(|_| {
        format!(
            "{{\"type\":\"{}\",\"id\":null}}",
            event.event_type.as_str()
        )
    })
}

/// Decode a raw JSON string into a `LiveEventWire`.
///
/// Returns `None` for any corrupt frame, unknown event type, or payload with extra fields
/// (matching `pema.live.bus.decode_event` and `ApiModel(extra="forbid")`).
pub fn decode_event(raw: &str) -> Option<LiveEventWire> {
    serde_json::from_str::<LiveEventWire>(raw).ok()
}

/// What one authenticated staff member may receive on their SSE stream:
/// the allowed event types and whether entity IDs are included.
///
/// Matches `pema.live.sse.StreamAccess` and `pema.api.live_access.stream_access_of`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamAccess {
    pub types: HashSet<LiveEventType>,
    pub with_ids: bool,
}

impl StreamAccess {
    /// Construct `StreamAccess` from an iterator of allowed event types and `with_ids` flag.
    pub fn new(types: impl IntoIterator<Item = LiveEventType>, with_ids: bool) -> Self {
        Self {
            types: types.into_iter().collect(),
            with_ids,
        }
    }

    /// Construct `StreamAccess` allowing all CRM live event types.
    pub fn all(with_ids: bool) -> Self {
        Self::new(LiveEventType::ALL, with_ids)
    }

    /// Construct `StreamAccess` from CRM RBAC flags (`crm.task.read`, `appointment.read`,
    /// and `is_doctor_scoped`). Mirrors `pema.api.live_access.stream_access_of`.
    pub fn from_permissions(
        can_read_tasks: bool,
        can_read_appointments: bool,
        is_doctor_scoped: bool,
    ) -> Self {
        let mut types = HashSet::with_capacity(2);
        if can_read_tasks {
            types.insert(LiveEventType::TasksChanged);
        }
        if can_read_appointments {
            types.insert(LiveEventType::AppointmentsChanged);
        }
        Self {
            types,
            with_ids: !is_doctor_scoped,
        }
    }

    /// Filter an outgoing event according to this staff member's access rules.
    ///
    /// Returns `None` if the event type is not permitted, or strips `id` to `None`
    /// when `with_ids` is `false` (doctor-scoped streams).
    pub fn filter(&self, event: &LiveEventWire) -> Option<LiveEventWire> {
        if !self.types.contains(&event.event_type) {
            return None;
        }
        if self.with_ids {
            Some(event.clone())
        } else {
            Some(event.clone().without_id())
        }
    }
}

/// Scope that exceeded the concurrent SSE stream limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamLimitScope {
    /// Per-user stream cap (`MAX_STREAMS_PER_USER`).
    User,
    /// Per-process / installation stream cap (`MAX_STREAMS_TOTAL`).
    Installation,
}

impl StreamLimitScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            StreamLimitScope::User => "user",
            StreamLimitScope::Installation => "installation",
        }
    }
}

impl fmt::Display for StreamLimitScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error returned when a user or process exceeds the allowed number of open SSE streams (HTTP 429).
#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[error("too many live streams ({scope})")]
pub struct TooManyStreamsError {
    pub scope: StreamLimitScope,
}

impl TooManyStreamsError {
    pub const fn user() -> Self {
        Self {
            scope: StreamLimitScope::User,
        }
    }

    pub const fn installation() -> Self {
        Self {
            scope: StreamLimitScope::Installation,
        }
    }
}

/// Errors from the live event bus / Redis adapter.
#[derive(Debug, Error)]
pub enum LiveError {
    #[error("redis error: {0}")]
    Redis(#[from] redis::RedisError),
    #[error("live channel resolution failed: {0}")]
    ChannelResolution(String),
    #[error("live bus connection lost")]
    BusDisconnected,
    #[error("live bus unavailable: {0}")]
    BusUnavailable(String),
}
