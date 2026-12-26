use hub_proto::ConnectorKind;
use serde_json::Value;
use sqlx::Row;

use crate::error::{account_write, StoreResult};
use crate::store::HubStore;
use crate::types::{HookEvent, HookJob};

const HOOK_LEASE_SECS: f64 = 60.0;

impl HubStore {
    pub async fn enqueue_hook(
        &self,
        connector: ConnectorKind,
        channel: &str,
        message_id: &str,
        event: &HookEvent,
    ) -> StoreResult<bool> {
        let payload = serde_json::to_value(event)?;

        let res = sqlx::query(
            "INSERT INTO hub_inbound_queue (
                 connector, channel, kind, message_id, conversation_id, event
             ) VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (channel, kind, message_id) DO NOTHING",
        )
        .bind(connector.as_str())
        .bind(channel)
        .bind(event.kind())
        .bind(message_id)
        .bind(event.conversation_id())
        .bind(payload)
        .execute(&self.pool)
        .await
        .map_err(account_write)?;

        Ok(res.rows_affected() > 0)
    }

    pub async fn claim_hooks(
        &self,
        connector: ConnectorKind,
        limit: i64,
    ) -> StoreResult<Vec<HookJob>> {
        if limit <= 0 {
            return Ok(Vec::new());
        }

        let rows = sqlx::query(
            "WITH heads AS (
                 SELECT DISTINCT ON (channel, conversation_id)
                     id
                 FROM hub_inbound_queue
                 WHERE connector = $1
                   AND status IN ('queued', 'sending')
                 ORDER BY channel, conversation_id, id ASC
             ),
             ready AS (
                 SELECT q.id
                 FROM hub_inbound_queue q
                 JOIN heads h ON h.id = q.id
                 WHERE (q.status = 'queued' AND q.available_at <= now())
                    OR (q.status = 'sending' AND (q.lease_until IS NULL OR q.lease_until <= now()))
                 ORDER BY q.id ASC
                 LIMIT $2
                 FOR UPDATE OF q SKIP LOCKED
             )
             UPDATE hub_inbound_queue q
             SET
                 status      = 'sending',
                 attempts    = q.attempts + 1,
                 lease_until = now() + make_interval(secs => $3::DOUBLE PRECISION),
                 updated_at  = now()
             FROM ready
             WHERE q.id = ready.id
             RETURNING q.id, q.channel, q.attempts, q.event",
        )
        .bind(connector.as_str())
        .bind(limit)
        .bind(HOOK_LEASE_SECS)
        .fetch_all(&self.pool)
        .await?;

        let mut jobs = Vec::with_capacity(rows.len());
        for row in rows {
            let event_val: Value = row.try_get("event")?;
            let event: HookEvent = serde_json::from_value(event_val)?;
            jobs.push(HookJob {
                id: row.try_get("id")?,
                channel: row.try_get("channel")?,
                attempts: row.try_get("attempts")?,
                event,
            });
        }
        jobs.sort_by_key(|job| job.id);
        Ok(jobs)
    }

    pub async fn complete_hook(&self, id: i64) -> StoreResult<()> {
        sqlx::query(
            "UPDATE hub_inbound_queue
             SET status = 'done', error = NULL, lease_until = NULL, updated_at = now()
             WHERE id = $1",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    pub async fn fail_hook(
        &self,
        id: i64,
        err: &str,
        retry_after_s: i64,
        give_up: bool,
    ) -> StoreResult<()> {
        if give_up {
            sqlx::query(
                "UPDATE hub_inbound_queue
                 SET status = 'expired', error = $2, lease_until = NULL, updated_at = now()
                 WHERE id = $1",
            )
            .bind(id)
            .bind(err)
            .execute(&self.pool)
            .await?;
        } else {
            let delay = retry_after_s.max(0) as f64;
            sqlx::query(
                "UPDATE hub_inbound_queue
                 SET
                     status       = 'queued',
                     error        = $2,
                     lease_until  = NULL,
                     available_at = now() + make_interval(secs => $3::DOUBLE PRECISION),
                     updated_at   = now()
                 WHERE id = $1",
            )
            .bind(id)
            .bind(err)
            .bind(delay)
            .execute(&self.pool)
            .await?;
        }

        Ok(())
    }
}
