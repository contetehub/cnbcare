use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use hub_proto::{ConnectorKind, OutboxRecord, OutboxStatus};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::Row;

use crate::error::{account_write, StoreError, StoreResult};
use crate::store::HubStore;
use crate::types::{Accepted, NewDelivery};

const OUTBOX_COLS: &str = "id, connector, channel, account_key, conversation_id, delivery_id, \
     part_index, parts, text, media_ref, user_id, reply_to, metadata, status, attempts, \
     error, platform_message_id, created_at";

impl HubStore {
    pub async fn accept_delivery(&self, delivery: &NewDelivery) -> StoreResult<Accepted> {
        let total_parts = i32::try_from(delivery.parts.len())
            .map_err(|_| StoreError::Corrupt("hub_outbox.parts"))?;
        let metadata = serde_json::to_value(&delivery.metadata)?;

        let mut tx = self.pool.begin().await?;
        let mut inserted: u64 = 0;

        for (index, part) in delivery.parts.iter().enumerate() {
            let part_index =
                i32::try_from(index).map_err(|_| StoreError::Corrupt("hub_outbox.part_index"))?;
            let res = sqlx::query(
                "INSERT INTO hub_outbox (
                     connector, channel, account_key, conversation_id, delivery_id,
                     part_index, parts, text, media_ref, user_id, reply_to, metadata
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
                 ON CONFLICT (delivery_id, part_index) DO NOTHING",
            )
            .bind(delivery.connector.as_str())
            .bind(&delivery.channel)
            .bind(&delivery.account_key)
            .bind(&delivery.conversation_id)
            .bind(&delivery.delivery_id)
            .bind(part_index)
            .bind(total_parts)
            .bind(&part.text)
            .bind(&part.media_ref)
            .bind(&delivery.user_id)
            .bind(&delivery.reply_to)
            .bind(&metadata)
            .execute(&mut *tx)
            .await
            .map_err(account_write)?;

            inserted += res.rows_affected();
        }

        if inserted == 0 && !delivery.parts.is_empty() {
            let existing: i64 =
                sqlx::query_scalar("SELECT COUNT(*)::BIGINT FROM hub_outbox WHERE delivery_id = $1")
                    .bind(&delivery.delivery_id)
                    .fetch_one(&mut *tx)
                    .await?;
            tx.commit().await?;
            return Ok(Accepted {
                parts: usize::try_from(existing).unwrap_or(delivery.parts.len()),
                duplicate: true,
            });
        }

        tx.commit().await?;
        Ok(Accepted {
            parts: delivery.parts.len(),
            duplicate: false,
        })
    }

    pub async fn claim_outbox(&self, limit: i64) -> StoreResult<Vec<Value>> {
        if limit <= 0 {
            return Ok(Vec::new());
        }

        let rows = sqlx::query(
            "WITH heads AS (
                 SELECT DISTINCT ON (account_key, conversation_id)
                     id
                 FROM hub_outbox
                 WHERE status IN ('queued', 'sending')
                 ORDER BY account_key, conversation_id, id ASC
             ),
             ready AS (
                 SELECT o.id
                 FROM hub_outbox o
                 JOIN heads h ON h.id = o.id
                 WHERE o.status = 'queued'
                   AND o.available_at <= now()
                 ORDER BY o.id ASC
                 LIMIT $1
                 FOR UPDATE OF o SKIP LOCKED
             )
             UPDATE hub_outbox o
             SET
                 status     = 'sending',
                 attempts   = o.attempts + 1,
                 updated_at = now()
             FROM ready
             WHERE o.id = ready.id
             RETURNING
                 o.id, o.connector, o.channel, o.account_key, o.conversation_id,
                 o.delivery_id, o.part_index, o.parts, o.text, o.media_ref,
                 o.user_id, o.reply_to, o.metadata, o.status, o.attempts,
                 o.error, o.platform_message_id, o.created_at",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        let mut records: Vec<OutboxRecord> =
            rows.into_iter().map(row_to_outbox).collect::<StoreResult<_>>()?;
        records.sort_by_key(|rec| rec.id);
        records
            .into_iter()
            .map(|rec| Ok(serde_json::to_value(rec)?))
            .collect()
    }

    pub async fn mark_outbox_sent(
        &self,
        id: i64,
        platform_msg_id: Option<&str>,
    ) -> StoreResult<()> {
        sqlx::query(
            "UPDATE hub_outbox
             SET
                 status              = 'sent',
                 error               = NULL,
                 platform_message_id = COALESCE($2, platform_message_id),
                 updated_at          = now()
             WHERE id = $1",
        )
        .bind(id)
        .bind(platform_msg_id)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    pub async fn mark_outbox_failed(
        &self,
        id: i64,
        err: &str,
        retry_after_s: Option<i64>,
        unknown: bool,
    ) -> StoreResult<()> {
        if unknown {
            sqlx::query(
                "UPDATE hub_outbox
                 SET status = 'unknown', error = $2, updated_at = now()
                 WHERE id = $1",
            )
            .bind(id)
            .bind(err)
            .execute(&self.pool)
            .await?;
        } else if let Some(delay_s) = retry_after_s {
            let delay = delay_s.max(0) as f64;
            sqlx::query(
                "UPDATE hub_outbox
                 SET
                     status       = 'queued',
                     error        = $2,
                     available_at = now() + make_interval(secs => $3::DOUBLE PRECISION),
                     updated_at   = now()
                 WHERE id = $1",
            )
            .bind(id)
            .bind(err)
            .bind(delay)
            .execute(&self.pool)
            .await?;
        } else {
            sqlx::query(
                "UPDATE hub_outbox
                 SET status = 'failed', error = $2, updated_at = now()
                 WHERE id = $1",
            )
            .bind(id)
            .bind(err)
            .execute(&self.pool)
            .await?;
        }

        Ok(())
    }

    pub async fn list_outbox(
        &self,
        connector: Option<ConnectorKind>,
        account_key: Option<&str>,
        status: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> StoreResult<Vec<Value>> {
        let sql = format!(
            "SELECT {OUTBOX_COLS}
             FROM hub_outbox
             WHERE ($1::TEXT IS NULL OR connector = $1)
               AND ($2::TEXT IS NULL OR account_key = $2)
               AND ($3::TEXT IS NULL OR status = $3)
             ORDER BY id DESC
             LIMIT $4 OFFSET $5"
        );
        let rows = sqlx::query(&sql)
            .bind(connector.map(ConnectorKind::as_str))
            .bind(account_key)
            .bind(status)
            .bind(limit.max(0))
            .bind(offset.max(0))
            .fetch_all(&self.pool)
            .await?;

        rows.into_iter()
            .map(|row| Ok(serde_json::to_value(row_to_outbox(row)?)?))
            .collect()
    }
}

fn row_to_outbox(row: PgRow) -> StoreResult<OutboxRecord> {
    let connector_str: String = row.try_get("connector")?;
    let connector = ConnectorKind::parse(&connector_str)
        .ok_or(StoreError::Corrupt("hub_outbox.connector"))?;
    let status_str: String = row.try_get("status")?;
    let status =
        OutboxStatus::parse(&status_str).ok_or(StoreError::Corrupt("hub_outbox.status"))?;
    let meta_val: Value = row.try_get("metadata")?;
    let metadata: BTreeMap<String, String> = serde_json::from_value(meta_val)?;
    let created_at: DateTime<Utc> = row.try_get("created_at")?;

    Ok(OutboxRecord {
        id: row.try_get("id")?,
        connector,
        channel: row.try_get("channel")?,
        account_key: row.try_get("account_key")?,
        conversation_id: row.try_get("conversation_id")?,
        delivery_id: row.try_get("delivery_id")?,
        part_index: row.try_get("part_index")?,
        parts: row.try_get("parts")?,
        text: row.try_get("text")?,
        media_ref: row.try_get("media_ref")?,
        user_id: row.try_get("user_id")?,
        reply_to: row.try_get("reply_to")?,
        metadata,
        status,
        attempts: row.try_get("attempts")?,
        error: row.try_get("error")?,
        platform_message_id: row.try_get("platform_message_id")?,
        created_at: created_at.timestamp_millis(),
    })
}
