use sqlx::Row;

use crate::error::{account_write, StoreResult};
use crate::store::HubStore;
use crate::types::{AttemptOutcome, AttemptStart};

impl HubStore {
    pub async fn begin_attempt(
        &self,
        request_id: &str,
        account_key: &str,
        thread_id: &str,
        text: &str,
        at: i64,
    ) -> StoreResult<AttemptStart> {
        let res = sqlx::query(
            "INSERT INTO hub_send_attempt (
                 request_id, account_key, thread_id, text, at, state, updated_at
             ) VALUES ($1, $2, $3, $4, $5, 'pending', now())",
        )
        .bind(request_id)
        .bind(account_key)
        .bind(thread_id)
        .bind(text)
        .bind(at)
        .execute(&self.pool)
        .await;

        match res {
            Ok(_) => Ok(AttemptStart::Started),
            Err(sqlx::Error::Database(ref db)) if db.is_unique_violation() => {
                if db.constraint() == Some("hub_send_attempt_open") {
                    let exists: Option<i32> = sqlx::query_scalar(
                        "SELECT 1 FROM hub_send_attempt WHERE request_id = $1",
                    )
                    .bind(request_id)
                    .fetch_optional(&self.pool)
                    .await?;
                    if exists.is_some() {
                        Ok(AttemptStart::Duplicate)
                    } else {
                        Ok(AttemptStart::Pending)
                    }
                } else {
                    Ok(AttemptStart::Duplicate)
                }
            }
            Err(err) => Err(account_write(err)),
        }
    }

    pub async fn finish_attempt(
        &self,
        request_id: &str,
        outcome: AttemptOutcome,
    ) -> StoreResult<()> {
        let state = match outcome {
            AttemptOutcome::Sent => "sent",
            AttemptOutcome::Rejected => "rejected",
            AttemptOutcome::Unknown => "unknown",
        };

        sqlx::query(
            "UPDATE hub_send_attempt
             SET state = $2, updated_at = now()
             WHERE request_id = $1
               AND state IN ('pending', 'unknown')",
        )
        .bind(request_id)
        .bind(state)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    pub async fn pending_attempt(
        &self,
        account_key: &str,
        thread_id: &str,
    ) -> StoreResult<Option<(i64, String)>> {
        let row = sqlx::query(
            "SELECT at, text
             FROM hub_send_attempt
             WHERE account_key = $1
               AND thread_id = $2
               AND state IN ('pending', 'unknown')
             ORDER BY at DESC
             LIMIT 1",
        )
        .bind(account_key)
        .bind(thread_id)
        .fetch_optional(&self.pool)
        .await?;

        match row {
            Some(r) => Ok(Some((r.try_get("at")?, r.try_get("text")?))),
            None => Ok(None),
        }
    }

    pub async fn resolve_pending(&self, account_key: &str, thread_id: &str) -> StoreResult<()> {
        sqlx::query(
            "UPDATE hub_send_attempt
             SET state = 'resolved', updated_at = now()
             WHERE account_key = $1
               AND thread_id = $2
               AND state IN ('pending', 'unknown')",
        )
        .bind(account_key)
        .bind(thread_id)
        .execute(&self.pool)
        .await?;

        Ok(())
    }
}
