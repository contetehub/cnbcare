//! Appointment change signaling and outbound agent event outbox/worker (`clinic.agent_event`).
//!
//! 1:1 Rust port of:
//! - `pema/clinic/actions/appointment_events.py`
//! - `pema/clinic/actions/agent_events.py`
//! - `pema/composition/agent_events_worker.py`
//!
//! Strictly enforces boundary invariant **L3** (`.claude/rules/agent-crm-boundary.md`):
//! - When `PEMA_AGENT_EVENTS_URL` is unset/empty (`!settings.agent_events_enabled()`),
//!   [`enqueue_appointment_event_tx`] and [`enqueue_person_event_tx`] are absolute NO-OPs
//!   (no rows written to `clinic.agent_event`) and [`AgentEventWorker::from_settings`] returns
//!   `None` (no worker runs).
//! - When enabled, outbound payloads carry ONLY non-PII schedule/consent fields (appointment id,
//!   channel, external_id, starts_at, duration_min, status, version, messages_consent, actor_type,
//!   occurred_at — never patient name, phone, doctor, or notes), signed as Ed25519 JWTs with
//!   `aud = "pema-agent-events"` via `crm_crypto::mint_agent_event_token`.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use crm_contracts::appointments::AppointmentStatus;
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::patients::ConsentKind;
use crm_contracts::{ActionContext, Settings};
use crm_crypto::{mint_agent_event_token, SigningKey};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::{FromRow, PgExecutor, Postgres, Row, Transaction};
use tokio::sync::{Mutex, Notify};
use uuid::Uuid;

use crate::common::{map_db_err, now_utc};
use crate::db::ClinicDb;

pub const APPOINTMENT_CHANGED_KIND: &str = "appointment.changed";
pub const PERSON_CHANGED_KIND: &str = "person.changed";

pub const SEND_TIMEOUT_SECS: u64 = 5;
pub const BATCH_SIZE: i64 = 50;
pub const MAX_ATTEMPTS: i32 = 8;
pub const RETRY_BASE_SECS: i64 = 30;
pub const RETRY_CAP_SECS: i64 = 3_600;
pub const MIN_ROUND_GAP_SECS: u64 = 5;
pub const CRASH_PAUSE_SECS: u64 = 30;
pub const KEEP_DELIVERED_DAYS: i64 = 7;
pub const KEEP_FAILED_DAYS: i64 = 30;
pub const CLEANUP_EVERY_SECS: i64 = 3_600;
pub const ERROR_CHARS: usize = 200;

/// Lightweight non-PII notification emitted after an appointment transaction commits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppointmentChange {
    pub appointment_id: Uuid,
    pub patient_id: Uuid,
    /// `"create"`, `"update"`, or transition verb (`"confirm"`, `"check_in"`, `"start"`,
    /// `"complete"`, `"cancel"`, `"miss"`).
    pub kind: String,
    /// Appointment status after the change.
    pub status: AppointmentStatus,
}

/// Async waker built on [`tokio::sync::Notify`] used to wake the CRM rule runner or the outbound
/// agent event worker right after a commit without timer polling.
#[derive(Debug, Default)]
pub struct AppointmentWaker {
    notify: Notify,
}

impl AppointmentWaker {
    pub fn new() -> Self {
        Self {
            notify: Notify::new(),
        }
    }

    /// Signal the waiting loop (stores one permit if no waiter is currently parked).
    pub fn notify(&self) {
        self.notify.notify_one();
    }

    /// Wait until [`Self::notify`] is called (or consume a stored permit immediately).
    pub fn notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.notify.notified()
    }
}

/// Minimal non-PII snapshot of an appointment passed to [`enqueue_appointment_event_tx`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppointmentEventSnapshot {
    pub id: Uuid,
    pub patient_id: Uuid,
    pub starts_at: DateTime<Utc>,
    pub duration_min: i32,
    pub status: AppointmentStatus,
    pub version: i32,
}

struct PatientChannelLink {
    channel: String,
    external_id: String,
}

impl<'r> FromRow<'r, PgRow> for PatientChannelLink {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            channel: row.try_get("channel")?,
            external_id: row.try_get("external_id")?,
        })
    }
}

/// Current `messaging` consent state of `patient_id` (newest row in append-only `clinic.consent`).
pub async fn current_messages_consent_tx<'e, E>(
    executor: E,
    clinic_id: Uuid,
    patient_id: Uuid,
) -> DomainResult<Option<bool>>
where
    E: PgExecutor<'e>,
{
    let granted: Option<bool> = sqlx::query_scalar(
        r#"
        SELECT granted
        FROM clinic.consent
        WHERE clinic_id = $1
          AND patient_id = $2
          AND kind = $3
        ORDER BY created_at DESC, id DESC
        LIMIT 1
        "#,
    )
    .bind(clinic_id)
    .bind(patient_id)
    .bind(ConsentKind::Messaging.as_str())
    .fetch_optional(executor)
    .await
    .map_err(map_db_err)?;

    Ok(granted)
}

async fn load_patient_channels_tx(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
    patient_id: Uuid,
) -> DomainResult<Vec<PatientChannelLink>> {
    sqlx::query_as(
        r#"
        SELECT channel, external_id
        FROM clinic.patient_channel
        WHERE clinic_id = $1
          AND patient_id = $2
        ORDER BY created_at ASC, id ASC
        "#,
    )
    .bind(clinic_id)
    .bind(patient_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(map_db_err)
}

async fn insert_agent_event_tx(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
    kind: &str,
    payload: Value,
) -> DomainResult<()> {
    sqlx::query(
        r#"
        INSERT INTO clinic.agent_event (clinic_id, kind, payload)
        VALUES ($1, $2, $3)
        "#,
    )
    .bind(clinic_id)
    .bind(kind)
    .bind(Json(payload))
    .execute(&mut **tx)
    .await
    .map_err(map_db_err)?;
    Ok(())
}

/// Enqueue `appointment.changed` outbox rows inside the caller's transaction (one per
/// `clinic.patient_channel` link of the patient).
///
/// **L3 invariant**: absolute NO-OP (returns `Ok(0)` without touching the DB) when
/// `!settings.agent_events_enabled()`. Callers should wake [`AppointmentWaker`] after `tx.commit()`
/// whenever the returned count is greater than 0.
pub async fn enqueue_appointment_event_tx(
    tx: &mut Transaction<'_, Postgres>,
    settings: &Settings,
    ctx: &ActionContext,
    appointment: &AppointmentEventSnapshot,
) -> DomainResult<usize> {
    if !settings.agent_events_enabled() {
        return Ok(0);
    }

    let links = load_patient_channels_tx(tx, ctx.clinic_id, appointment.patient_id).await?;
    if links.is_empty() {
        return Ok(0);
    }

    let consent = current_messages_consent_tx(&mut **tx, ctx.clinic_id, appointment.patient_id).await?;
    let starts_at = appointment.starts_at.to_rfc3339();
    let occurred_at = now_utc().to_rfc3339();
    let appointment_id = appointment.id.to_string();
    let status = appointment.status.as_str();
    let actor_type = ctx.actor_type.as_str();

    for link in &links {
        // L3: strictly non-PII fields only (no patient name, phone, doctor, or note).
        let payload = json!({
            "appointment_id": appointment_id,
            "channel": link.channel,
            "external_id": link.external_id,
            "starts_at": starts_at,
            "duration_min": appointment.duration_min,
            "status": status,
            "version": appointment.version,
            "messages_consent": consent,
            "actor_type": actor_type,
            "occurred_at": occurred_at,
        });
        insert_agent_event_tx(tx, ctx.clinic_id, APPOINTMENT_CHANGED_KIND, payload).await?;
    }

    Ok(links.len())
}

/// Enqueue `person.changed` outbox rows inside the caller's transaction when a patient's
/// `messaging` consent changes.
///
/// **L3 invariant**: absolute NO-OP (returns `Ok(0)`) when `!settings.agent_events_enabled()`.
pub async fn enqueue_person_event_tx(
    tx: &mut Transaction<'_, Postgres>,
    settings: &Settings,
    ctx: &ActionContext,
    patient_id: Uuid,
    messages_consent: Option<bool>,
) -> DomainResult<usize> {
    if !settings.agent_events_enabled() {
        return Ok(0);
    }

    let links = load_patient_channels_tx(tx, ctx.clinic_id, patient_id).await?;
    if links.is_empty() {
        return Ok(0);
    }

    let occurred_at = now_utc().to_rfc3339();
    let actor_type = ctx.actor_type.as_str();

    for link in &links {
        let payload = json!({
            "channel": link.channel,
            "external_id": link.external_id,
            "messages_consent": messages_consent,
            "actor_type": actor_type,
            "occurred_at": occurred_at,
        });
        insert_agent_event_tx(tx, ctx.clinic_id, PERSON_CHANGED_KIND, payload).await?;
    }

    Ok(links.len())
}

/// Summary of one delivery round of [`AgentEventWorker`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryRound {
    pub sent: usize,
    pub failed: usize,
    pub next_due: Option<DateTime<Utc>>,
}

struct OutboxEventRow {
    id: i64,
    event_id: Uuid,
    kind: String,
    payload: Json<Value>,
    attempts: i32,
}

impl<'r> FromRow<'r, PgRow> for OutboxEventRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            event_id: row.try_get("event_id")?,
            kind: row.try_get("kind")?,
            payload: row.try_get("payload")?,
            attempts: row.try_get("attempts")?,
        })
    }
}

/// Background worker that drains `clinic.agent_event` and POSTs Ed25519-signed JWTs
/// (`aud = "pema-agent-events"`) to `PEMA_AGENT_EVENTS_URL` (L3).
pub struct AgentEventWorker {
    db: ClinicDb,
    url: String,
    signing_key: Arc<SigningKey>,
    waker: Arc<AppointmentWaker>,
    http: reqwest::Client,
    last_cleanup: Mutex<Option<DateTime<Utc>>>,
}

impl AgentEventWorker {
    /// Construct a worker only when `settings.agent_events_enabled()` is true (L3).
    /// Returns `None` when `PEMA_AGENT_EVENTS_URL` is unset or blank so no worker is started.
    pub fn from_settings(
        db: ClinicDb,
        settings: &Settings,
        signing_key: Arc<SigningKey>,
        waker: Arc<AppointmentWaker>,
    ) -> DomainResult<Option<Self>> {
        if !settings.agent_events_enabled() {
            return Ok(None);
        }
        let url = settings.agent_events_url.as_deref().unwrap_or("");
        Self::new(db, url, signing_key, waker)
    }

    /// Construct a worker for an explicit target URL. Returns `Ok(None)` if `url` is blank (L3).
    pub fn new(
        db: ClinicDb,
        url: &str,
        signing_key: Arc<SigningKey>,
        waker: Arc<AppointmentWaker>,
    ) -> DomainResult<Option<Self>> {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }

        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(SEND_TIMEOUT_SECS))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| {
                tracing::error!(error = %err, "failed to construct agent event HTTP client");
                DomainError::internal("Không thể khởi tạo HTTP client cho sự kiện agent.")
            })?;

        Ok(Some(Self {
            db,
            url: trimmed.to_string(),
            signing_key,
            waker,
            http,
            last_cleanup: Mutex::new(None),
        }))
    }

    /// Wake the worker after committing new outbox rows.
    pub fn wake(&self) {
        self.waker.notify();
    }

    async fn load_due(&self, at: DateTime<Utc>) -> DomainResult<Vec<OutboxEventRow>> {
        sqlx::query_as(
            r#"
            SELECT id, event_id, kind, payload, attempts
            FROM clinic.agent_event
            WHERE delivered_at IS NULL
              AND failed_at IS NULL
              AND next_attempt_at <= $1
            ORDER BY id ASC
            LIMIT $2
            "#,
        )
        .bind(at)
        .bind(BATCH_SIZE)
        .fetch_all(self.db.pool())
        .await
        .map_err(map_db_err)
    }

    async fn next_due(&self) -> DomainResult<Option<DateTime<Utc>>> {
        let next: Option<Option<DateTime<Utc>>> = sqlx::query_scalar(
            r#"
            SELECT MIN(next_attempt_at)
            FROM clinic.agent_event
            WHERE delivered_at IS NULL
              AND failed_at IS NULL
            "#,
        )
        .fetch_optional(self.db.pool())
        .await
        .map_err(map_db_err)?;

        Ok(next.flatten())
    }

    async fn mark_delivered(&self, row: &OutboxEventRow, at: DateTime<Utc>) -> DomainResult<()> {
        sqlx::query(
            r#"
            UPDATE clinic.agent_event
            SET delivered_at = $1,
                attempts = $2,
                last_error = NULL
            WHERE id = $3
            "#,
        )
        .bind(at)
        .bind(row.attempts.saturating_add(1))
        .bind(row.id)
        .execute(self.db.pool())
        .await
        .map_err(map_db_err)?;
        Ok(())
    }

    async fn mark_failed_try(
        &self,
        row: &OutboxEventRow,
        reason: &str,
        at: DateTime<Utc>,
    ) -> DomainResult<()> {
        let attempts = row.attempts.saturating_add(1);
        let truncated = truncate_chars(reason, ERROR_CHARS);

        if attempts >= MAX_ATTEMPTS {
            sqlx::query(
                r#"
                UPDATE clinic.agent_event
                SET attempts = $1,
                    last_error = $2,
                    failed_at = $3
                WHERE id = $4
                "#,
            )
            .bind(attempts)
            .bind(truncated)
            .bind(at)
            .bind(row.id)
            .execute(self.db.pool())
            .await
            .map_err(map_db_err)?;
        } else {
            let shift = (attempts - 1).clamp(0, 20) as u32;
            let delay_secs = RETRY_BASE_SECS
                .saturating_mul(1_i64 << shift)
                .min(RETRY_CAP_SECS);
            let next_attempt_at = at + chrono::Duration::seconds(delay_secs);

            sqlx::query(
                r#"
                UPDATE clinic.agent_event
                SET attempts = $1,
                    last_error = $2,
                    next_attempt_at = $3
                WHERE id = $4
                "#,
            )
            .bind(attempts)
            .bind(truncated)
            .bind(next_attempt_at)
            .bind(row.id)
            .execute(self.db.pool())
            .await
            .map_err(map_db_err)?;
        }
        Ok(())
    }

    /// Deliver one batch of due events without holding any open database transaction across HTTP.
    pub async fn deliver_due(&self) -> DomainResult<DeliveryRound> {
        let mut sent = 0usize;
        let mut failed = 0usize;

        let due_rows = self.load_due(now_utc()).await?;
        for row in &due_rows {
            let token = match mint_agent_event_token(
                &self.signing_key,
                row.event_id,
                &row.kind,
                &row.payload.0,
                now_utc(),
            ) {
                Ok(t) => t,
                Err(_) => {
                    self.mark_failed_try(row, "SigningError", now_utc()).await?;
                    failed += 1;
                    continue;
                }
            };

            match self.http.post(&self.url).bearer_auth(&token).send().await {
                Ok(resp) if resp.status().is_success() => {
                    self.mark_delivered(row, now_utc()).await?;
                    sent += 1;
                }
                Ok(resp) => {
                    let status_msg = format!("HTTP {}", resp.status().as_u16());
                    self.mark_failed_try(row, &status_msg, now_utc()).await?;
                    failed += 1;
                }
                Err(err) => {
                    let label = classify_transport_error(&err);
                    self.mark_failed_try(row, label, now_utc()).await?;
                    failed += 1;
                    // Agent is unreachable: stop the round immediately so remaining rows wait.
                    break;
                }
            }
        }

        let next_due = self.next_due().await?;
        Ok(DeliveryRound {
            sent,
            failed,
            next_due,
        })
    }

    /// Purge old delivered (>7 days) and failed (>30 days) rows from `clinic.agent_event`.
    pub async fn cleanup(&self) -> DomainResult<()> {
        let at = now_utc();
        let delivered_cutoff = at - chrono::Duration::days(KEEP_DELIVERED_DAYS);
        let failed_cutoff = at - chrono::Duration::days(KEEP_FAILED_DAYS);

        sqlx::query("DELETE FROM clinic.agent_event WHERE delivered_at < $1")
            .bind(delivered_cutoff)
            .execute(self.db.pool())
            .await
            .map_err(map_db_err)?;

        sqlx::query("DELETE FROM clinic.agent_event WHERE failed_at < $1")
            .bind(failed_cutoff)
            .execute(self.db.pool())
            .await
            .map_err(map_db_err)?;

        let mut guard = self.last_cleanup.lock().await;
        *guard = Some(at);
        Ok(())
    }

    async fn cleanup_if_due(&self) -> DomainResult<()> {
        let should_run = {
            let guard = self.last_cleanup.lock().await;
            match *guard {
                None => true,
                Some(last) => {
                    now_utc().signed_duration_since(last)
                        >= chrono::Duration::seconds(CLEANUP_EVERY_SECS)
                }
            }
        };
        if should_run {
            self.cleanup().await?;
        }
        Ok(())
    }

    /// Event-driven worker loop: sleeps until woken by [`AppointmentWaker`] or until the next
    /// retry timestamp is due (never polls on a fixed timer).
    pub async fn run(&self) {
        loop {
            let wait: Option<Duration> = match self.run_once().await {
                Ok(w) => w,
                Err(err) => {
                    tracing::error!(code = %err.code, "agent events round failed");
                    Some(Duration::from_secs(CRASH_PAUSE_SECS))
                }
            };

            match wait {
                Some(dur) => {
                    let _ = tokio::time::timeout(dur, self.waker.notified()).await;
                }
                None => {
                    self.waker.notified().await;
                }
            }
        }
    }

    async fn run_once(&self) -> DomainResult<Option<Duration>> {
        self.cleanup_if_due().await?;
        let done = self.deliver_due().await?;
        if done.sent > 0 || done.failed > 0 {
            tracing::info!(sent = done.sent, failed = done.failed, "agent events");
        }

        let mut wait_secs: Option<f64> = done.next_due.map(|due| {
            let diff_ms = due.signed_duration_since(now_utc()).num_milliseconds();
            if diff_ms <= 0 {
                0.0
            } else {
                diff_ms as f64 / 1000.0
            }
        });
        if done.failed > 0 {
            let floor = MIN_ROUND_GAP_SECS as f64;
            wait_secs = Some(wait_secs.unwrap_or(0.0).max(floor));
        }

        Ok(wait_secs.map(Duration::from_secs_f64))
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

fn classify_transport_error(err: &reqwest::Error) -> &'static str {
    if err.is_timeout() {
        "TimeoutError"
    } else if err.is_connect() {
        "ConnectError"
    } else if err.is_redirect() {
        "RedirectError"
    } else if err.is_request() {
        "RequestError"
    } else {
        "TransportError"
    }
}
