//! Live updates (ST-R): `GET /api/v1/events` SSE payload and [`LivePublisher`] trait.
//!
//! Mirror 1:1 of `pema_contracts.live` and the publisher interface of `pema.live.publisher`.
//! An event carries only `type` and optional object `id`, never any PII or clinical content.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::roles::Permission;

/// Redis pub/sub channel prefix (`pema:live:<clinic_id>`).
pub const CHANNEL_PREFIX: &str = "pema:live";

/// Build the per-installation pub/sub channel name.
pub fn channel_name(clinic_id: Uuid) -> String {
    format!("{CHANNEL_PREFIX}:{clinic_id}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LiveEventType {
    /// A CSKH task was created, resolved or superseded.
    #[serde(rename = "tasks.changed")]
    TasksChanged,
    /// An appointment was booked, moved or went through a reception transition.
    #[serde(rename = "appointments.changed")]
    AppointmentsChanged,
}

impl LiveEventType {
    pub const ALL: &'static [LiveEventType] = &[Self::TasksChanged, Self::AppointmentsChanged];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TasksChanged => "tasks.changed",
            Self::AppointmentsChanged => "appointments.changed",
        }
    }

    /// Permission required to receive events of this type on the SSE stream.
    pub const fn required_permission(self) -> Permission {
        match self {
            Self::TasksChanged => Permission::CrmTaskRead,
            Self::AppointmentsChanged => Permission::AppointmentRead,
        }
    }
}

impl fmt::Display for LiveEventType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for LiveEventType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "tasks.changed" => Ok(Self::TasksChanged),
            "appointments.changed" => Ok(Self::AppointmentsChanged),
            other => Err(format!("unknown live event type: {other}")),
        }
    }
}

/// The `data` of one server-sent event (`{"type": "...", "id": "<uuid or null>"}`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LiveEvent {
    #[serde(rename = "type")]
    pub event_type: LiveEventType,
    #[serde(default)]
    pub id: Option<Uuid>,
}

impl LiveEvent {
    pub fn new(event_type: LiveEventType, id: Option<Uuid>) -> Self {
        Self { event_type, id }
    }
}

/// Non-blocking, best-effort live event emitter invoked after a DB transaction commits.
pub trait LivePublisher: Send + Sync {
    /// Emit a live event. Must never fail the caller or block the transaction.
    fn emit(&self, event_type: LiveEventType, entity_id: Option<Uuid>);

    /// Convenience helper to emit an already-constructed [`LiveEvent`].
    fn emit_event(&self, event: LiveEvent) {
        self.emit(event.event_type, event.id);
    }
}

/// No-op [`LivePublisher`] used when live streaming is disabled or unwired.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopLivePublisher;

impl LivePublisher for NoopLivePublisher {
    fn emit(&self, _event_type: LiveEventType, _entity_id: Option<Uuid>) {}
}
