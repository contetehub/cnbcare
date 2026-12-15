//! Proactive outbound messaging (`proactive.py` port).
//!
//! Pushes agent-initiated instructions through the same ingress queue and channel hub
//! as inbound messages, tagged with `PROACTIVE = "1"` so they follow H8 isolation rules,
//! never merge with customer turns, never send customer failure apologies, and suppress
//! delivery when the model replies `SKIP`.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use agent_proto::{InboundMessage, ProactiveSender, ProactiveSent, PROACTIVE};
use async_trait::async_trait;

use crate::dispatcher::Dispatcher;
use crate::ingress::{
    is_finished, is_open_delivery, DELIVERY_PENDING, DELIVERY_SENDING, DELIVERY_SENT,
    DELIVERY_SKIPPED,
};

pub const DEFAULT_TURN_TIMEOUT_S: f64 = 180.0;
pub const DEFAULT_DELIVERY_TIMEOUT_S: f64 = 300.0;
pub const DEFAULT_POLL_S: f64 = 2.0;

/// Alias preserving the Python class name `DispatcherOutbox`.
pub type DispatcherOutbox = ProactiveService;

/// Sends proactive agent-initiated messages through `Dispatcher` and waits for turn + delivery.
#[derive(Clone)]
pub struct ProactiveService {
    dispatcher: Dispatcher,
    turn_timeout_s: f64,
    delivery_timeout_s: f64,
    poll_s: f64,
}

impl ProactiveService {
    pub fn new(dispatcher: Dispatcher) -> Self {
        Self {
            dispatcher,
            turn_timeout_s: DEFAULT_TURN_TIMEOUT_S,
            delivery_timeout_s: DEFAULT_DELIVERY_TIMEOUT_S,
            poll_s: DEFAULT_POLL_S,
        }
    }

    pub fn with_timeouts(
        mut self,
        turn_timeout_s: f64,
        delivery_timeout_s: f64,
        poll_s: f64,
    ) -> Self {
        self.turn_timeout_s = turn_timeout_s.max(0.1);
        self.delivery_timeout_s = delivery_timeout_s.max(0.1);
        self.poll_s = poll_s.max(0.05);
        self
    }

    pub fn dispatcher(&self) -> &Dispatcher {
        &self.dispatcher
    }
}

#[async_trait]
impl ProactiveSender for ProactiveService {
    async fn send_to(
        &self,
        channel: &str,
        conversation_id: &str,
        user_id: &str,
        message_id: &str,
        instruction: &str,
    ) -> anyhow::Result<ProactiveSent> {
        let mut metadata = BTreeMap::new();
        metadata.insert(PROACTIVE.to_string(), "1".to_string());

        let inbound = InboundMessage {
            channel: channel.to_string(),
            conversation_id: conversation_id.to_string(),
            user_id: user_id.to_string(),
            message_id: message_id.to_string(),
            text: instruction.to_string(),
            metadata,
            trusted: None,
        };

        let (accepted, _) = self.dispatcher.accept(inbound, None, true).await?;
        let mut record = self
            .dispatcher
            .wait(accepted.id, Duration::from_secs_f64(self.turn_timeout_s))
            .await?;

        if !is_finished(&record) {
            return Ok(ProactiveSent {
                counted: true,
                note: "the turn was still running".to_string(),
            });
        }

        let deadline = Instant::now() + Duration::from_secs_f64(self.delivery_timeout_s);
        let poll = Duration::from_secs_f64(self.poll_s);
        while is_open_delivery(record.delivery.as_deref()) && Instant::now() < deadline {
            tokio::time::sleep(poll).await;
            if let Some(fresh) = self.dispatcher.get_record(record.id).await? {
                record = fresh;
            }
        }

        match record.delivery.as_deref() {
            Some(DELIVERY_SENT) => Ok(ProactiveSent {
                counted: true,
                note: String::new(),
            }),
            Some(DELIVERY_SENDING) => Ok(ProactiveSent {
                counted: true,
                note: "still being sent".to_string(),
            }),
            Some(DELIVERY_PENDING) => {
                self.dispatcher
                    .finish_delivery(record.id, DELIVERY_SKIPPED, Some("not sent in time"))
                    .await?;
                Ok(ProactiveSent {
                    counted: false,
                    note: "not sent in time".to_string(),
                })
            }
            other => {
                let note = record
                    .delivery_error
                    .or(record.error_kind)
                    .or_else(|| other.map(str::to_string))
                    .unwrap_or_else(|| "unknown".to_string());
                Ok(ProactiveSent {
                    counted: false,
                    note,
                })
            }
        }
    }
}
