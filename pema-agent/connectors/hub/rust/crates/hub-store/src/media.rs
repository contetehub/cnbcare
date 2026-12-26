use sqlx::Row;
use uuid::Uuid;

use crate::error::{account_write, StoreResult};
use crate::store::HubStore;

impl HubStore {
    pub async fn put_media(
        &self,
        account_key: &str,
        mime: &str,
        bytes: &[u8],
    ) -> StoreResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO hub_media_blob (id, account_key, mime, bytes)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(id)
        .bind(account_key)
        .bind(mime)
        .bind(bytes)
        .execute(&self.pool)
        .await
        .map_err(account_write)?;

        Ok(id)
    }

    pub async fn get_media(&self, id: Uuid) -> StoreResult<Option<(String, String, Vec<u8>)>> {
        let row = sqlx::query(
            "SELECT account_key, mime, bytes
             FROM hub_media_blob
             WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;

        match row {
            Some(r) => Ok(Some((
                r.try_get("account_key")?,
                r.try_get("mime")?,
                r.try_get("bytes")?,
            ))),
            None => Ok(None),
        }
    }
}
