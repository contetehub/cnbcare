use std::collections::{BTreeMap, HashSet};

use hub_proto::{Direction, PemaHubMessage, PemaHubTag, PemaHubThread};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::Row;

use crate::error::{account_write, StoreError, StoreResult};
use crate::store::HubStore;
use crate::types::WindowStats;

impl HubStore {
    pub async fn list_threads(
        &self,
        account_key: &str,
        limit: i64,
    ) -> StoreResult<Vec<PemaHubThread>> {
        let rows = sqlx::query(
            "SELECT thread_id, name, peer, at, snippet, unread, comment, livestream, post, tags, remote
             FROM hub_thread
             WHERE account_key = $1
             ORDER BY at DESC, thread_id ASC
             LIMIT $2",
        )
        .bind(account_key)
        .bind(limit.max(0))
        .fetch_all(&self.pool)
        .await?;

        rows.into_iter().map(row_to_thread).collect()
    }

    pub async fn get_thread(
        &self,
        account_key: &str,
        thread_id: &str,
    ) -> StoreResult<Option<PemaHubThread>> {
        let row = sqlx::query(
            "SELECT thread_id, name, peer, at, snippet, unread, comment, livestream, post, tags, remote
             FROM hub_thread
             WHERE account_key = $1 AND thread_id = $2",
        )
        .bind(account_key)
        .bind(thread_id)
        .fetch_optional(&self.pool)
        .await?;

        row.map(row_to_thread).transpose()
    }

    pub async fn upsert_thread(&self, account_key: &str, thread: &PemaHubThread) -> StoreResult<()> {
        let tags = serde_json::to_value(&thread.tags)?;

        sqlx::query(
            "INSERT INTO hub_thread (
                 account_key, thread_id, name, peer, at, snippet, unread,
                 comment, livestream, post, tags, remote
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
             ON CONFLICT (account_key, thread_id) DO UPDATE SET
                 name       = CASE WHEN EXCLUDED.name <> '' THEN EXCLUDED.name ELSE hub_thread.name END,
                 peer       = COALESCE(EXCLUDED.peer, hub_thread.peer),
                 at         = GREATEST(hub_thread.at, EXCLUDED.at),
                 snippet    = CASE
                     WHEN EXCLUDED.at >= hub_thread.at AND EXCLUDED.snippet IS NOT NULL THEN EXCLUDED.snippet
                     ELSE hub_thread.snippet
                 END,
                 unread     = EXCLUDED.unread,
                 comment    = EXCLUDED.comment,
                 livestream = EXCLUDED.livestream,
                 post       = COALESCE(EXCLUDED.post, hub_thread.post),
                 tags       = EXCLUDED.tags,
                 remote     = COALESCE(EXCLUDED.remote, hub_thread.remote)",
        )
        .bind(account_key)
        .bind(&thread.id)
        .bind(&thread.name)
        .bind(&thread.peer)
        .bind(thread.at)
        .bind(&thread.snippet)
        .bind(thread.unread)
        .bind(thread.comment)
        .bind(thread.livestream)
        .bind(&thread.post)
        .bind(tags)
        .bind(&thread.remote)
        .execute(&self.pool)
        .await
        .map_err(account_write)?;

        Ok(())
    }

    pub async fn list_messages(
        &self,
        account_key: &str,
        thread_id: &str,
        limit: i64,
    ) -> StoreResult<Vec<PemaHubMessage>> {
        let rows = sqlx::query(
            "SELECT
                 message_id, client_id, direction, at, text, images,
                 can_reply, can_private, private_sent, removed, comment_id,
                 sender, sender_name, parent
             FROM (
                 SELECT
                     message_id, seq, client_id, direction, at, text, images,
                     can_reply, can_private, private_sent, removed, comment_id,
                     sender, sender_name, parent
                 FROM hub_message
                 WHERE account_key = $1 AND thread_id = $2
                 ORDER BY at DESC, seq DESC
                 LIMIT $3
             ) recent
             ORDER BY at ASC, seq ASC",
        )
        .bind(account_key)
        .bind(thread_id)
        .bind(limit.max(0))
        .fetch_all(&self.pool)
        .await?;

        rows.into_iter().map(row_to_message).collect()
    }

    pub async fn upsert_message(
        &self,
        account_key: &str,
        thread_id: &str,
        msg: &PemaHubMessage,
        sender: Option<&str>,
        sender_name: Option<&str>,
        parent: Option<&str>,
    ) -> StoreResult<()> {
        let images = serde_json::to_value(&msg.images)?;
        let eff_sender = sender.or(msg.sender.as_deref());
        let eff_sender_name = sender_name.or(msg.sender_name.as_deref());
        let eff_parent = parent.or(msg.parent.as_deref());

        sqlx::query(
            "INSERT INTO hub_message (
                 account_key, thread_id, message_id, client_id, direction, at, text, images,
                 can_reply, can_private, private_sent, removed, comment_id,
                 sender, sender_name, parent
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)
             ON CONFLICT (account_key, thread_id, message_id) DO UPDATE SET
                 client_id    = COALESCE(EXCLUDED.client_id, hub_message.client_id),
                 direction    = EXCLUDED.direction,
                 at           = EXCLUDED.at,
                 text         = COALESCE(EXCLUDED.text, hub_message.text),
                 images       = CASE
                     WHEN jsonb_array_length(EXCLUDED.images) > 0 THEN EXCLUDED.images
                     ELSE hub_message.images
                 END,
                 can_reply    = EXCLUDED.can_reply,
                 can_private  = EXCLUDED.can_private,
                 private_sent = hub_message.private_sent OR EXCLUDED.private_sent,
                 removed      = hub_message.removed OR EXCLUDED.removed,
                 comment_id   = COALESCE(EXCLUDED.comment_id, hub_message.comment_id),
                 sender       = COALESCE(EXCLUDED.sender, hub_message.sender),
                 sender_name  = COALESCE(EXCLUDED.sender_name, hub_message.sender_name),
                 parent       = COALESCE(EXCLUDED.parent, hub_message.parent)",
        )
        .bind(account_key)
        .bind(thread_id)
        .bind(&msg.id)
        .bind(&msg.client_id)
        .bind(msg.direction.as_str())
        .bind(msg.at)
        .bind(&msg.text)
        .bind(images)
        .bind(msg.can_reply)
        .bind(msg.can_private)
        .bind(msg.private_sent)
        .bind(msg.removed)
        .bind(&msg.comment_id)
        .bind(eff_sender)
        .bind(eff_sender_name)
        .bind(eff_parent)
        .execute(&self.pool)
        .await
        .map_err(account_write)?;

        Ok(())
    }

    pub async fn contact_names(
        &self,
        account_key: &str,
        user_ids: &[String],
    ) -> StoreResult<BTreeMap<String, String>> {
        let mut names = BTreeMap::new();
        if user_ids.is_empty() {
            return Ok(names);
        }

        let wanted: HashSet<&str> = user_ids.iter().map(String::as_str).collect();

        let thread_rows = sqlx::query(
            "SELECT peer, thread_id, name
             FROM hub_thread
             WHERE account_key = $1
               AND (peer = ANY($2) OR thread_id = ANY($2))
               AND btrim(name) <> ''
             ORDER BY at DESC",
        )
        .bind(account_key)
        .bind(user_ids)
        .fetch_all(&self.pool)
        .await?;

        for row in thread_rows {
            let peer: Option<String> = row.try_get("peer")?;
            let thread_id: String = row.try_get("thread_id")?;
            let name: String = row.try_get("name")?;

            if let Some(p) = peer {
                if wanted.contains(p.as_str()) {
                    names.entry(p).or_insert_with(|| name.clone());
                }
            }
            if wanted.contains(thread_id.as_str()) {
                names.entry(thread_id).or_insert(name);
            }
        }

        let msg_rows = sqlx::query(
            "SELECT DISTINCT ON (sender) sender, sender_name
             FROM hub_message
             WHERE account_key = $1
               AND sender = ANY($2)
               AND sender_name IS NOT NULL
               AND btrim(sender_name) <> ''
             ORDER BY sender, at DESC, seq DESC",
        )
        .bind(account_key)
        .bind(user_ids)
        .fetch_all(&self.pool)
        .await?;

        for row in msg_rows {
            let sender: String = row.try_get("sender")?;
            let sender_name: String = row.try_get("sender_name")?;
            names.entry(sender).or_insert(sender_name);
        }

        Ok(names)
    }

    pub async fn window_stats(
        &self,
        account_key: &str,
        thread_id: &str,
    ) -> StoreResult<WindowStats> {
        let row = sqlx::query(
            "WITH last_in AS (
                 SELECT MAX(at) AS at
                 FROM hub_message
                 WHERE account_key = $1 AND thread_id = $2 AND direction = 'in'
             )
             SELECT
                 (SELECT at FROM last_in) AS last_inbound,
                 COUNT(*)::BIGINT AS sent_since
             FROM hub_message
             WHERE account_key = $1
               AND thread_id = $2
               AND direction = 'out'
               AND ((SELECT at FROM last_in) IS NULL OR at >= (SELECT at FROM last_in))",
        )
        .bind(account_key)
        .bind(thread_id)
        .fetch_one(&self.pool)
        .await?;

        Ok(WindowStats {
            last_inbound: row.try_get("last_inbound")?,
            sent_since: row.try_get("sent_since")?,
        })
    }
}

fn row_to_thread(row: PgRow) -> StoreResult<PemaHubThread> {
    let tags_val: Value = row.try_get("tags")?;
    let tags: Vec<PemaHubTag> = serde_json::from_value(tags_val)?;

    Ok(PemaHubThread {
        id: row.try_get("thread_id")?,
        name: row.try_get("name")?,
        peer: row.try_get("peer")?,
        at: row.try_get("at")?,
        snippet: row.try_get("snippet")?,
        unread: row.try_get("unread")?,
        comment: row.try_get("comment")?,
        livestream: row.try_get("livestream")?,
        post: row.try_get("post")?,
        tags,
        remote: row.try_get("remote")?,
    })
}

fn row_to_message(row: PgRow) -> StoreResult<PemaHubMessage> {
    let dir_str: String = row.try_get("direction")?;
    let direction =
        Direction::parse(&dir_str).ok_or(StoreError::Corrupt("hub_message.direction"))?;
    let images_val: Value = row.try_get("images")?;
    let images: Vec<String> = serde_json::from_value(images_val)?;

    Ok(PemaHubMessage {
        id: row.try_get("message_id")?,
        client_id: row.try_get("client_id")?,
        direction,
        at: row.try_get("at")?,
        text: row.try_get("text")?,
        images,
        can_reply: row.try_get("can_reply")?,
        can_private: row.try_get("can_private")?,
        private_sent: row.try_get("private_sent")?,
        removed: row.try_get("removed")?,
        comment_id: row.try_get("comment_id")?,
        sender: row.try_get("sender")?,
        sender_name: row.try_get("sender_name")?,
        parent: row.try_get("parent")?,
    })
}
