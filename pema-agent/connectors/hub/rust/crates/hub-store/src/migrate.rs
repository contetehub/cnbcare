use std::str::FromStr;

use hub_proto::{
    ConnectorKind, HubProvider, SANDBOX_ACCOUNT_KEY, SANDBOX_CHANNEL, SANDBOX_NAME, SANDBOX_PAGE_ID,
};
use serde_json::json;
use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection, PgConnection};

use crate::error::StoreResult;

const HUB_DB_NAME: &str = "pema_hub_conn";
const ROLE_SQL: &str = include_str!("../migrations/0000_role.sql");
const SCHEMA_SQL: &str = include_str!("../migrations/0001_hub.sql");

const SANDBOX_THREAD_ID: &str = "sandbox-conv-001";
const SANDBOX_PEER_ID: &str = "sandbox-user-001";
const SANDBOX_PEER_NAME: &str = "Nguyễn Lan Anh";
const SANDBOX_MSG_ID: &str = "sandbox-msg-001";
const SANDBOX_MSG_TEXT: &str =
    "Chào Pema Clinic, em muốn hỏi lịch khám và tư vấn da trong tuần này ạ.";

pub async fn bootstrap_and_migrate(superuser_url: &str, app_password: &str) -> StoreResult<()> {
    let maint_opts = PgConnectOptions::from_str(superuser_url)?;
    let mut maint = PgConnection::connect_with(&maint_opts).await?;

    // PostgreSQL forbids CREATE DATABASE inside a transaction block.
    let exists: Option<i32> = sqlx::query_scalar("SELECT 1 FROM pg_database WHERE datname = $1")
        .bind(HUB_DB_NAME)
        .fetch_optional(&mut maint)
        .await?;
    if exists.is_none() {
        if let Err(err) = sqlx::raw_sql("CREATE DATABASE pema_hub_conn")
            .execute(&mut maint)
            .await
        {
            let duplicate_db = matches!(
                &err,
                sqlx::Error::Database(db) if db.code().as_deref() == Some("42P04")
            );
            if !duplicate_db {
                return Err(err.into());
            }
        }
    }

    let mut role_tx = maint.begin().await?;
    sqlx::query("SELECT set_config('hub.role_secret', $1, true)")
        .bind(app_password)
        .execute(&mut *role_tx)
        .await?;
    sqlx::raw_sql(ROLE_SQL).execute(&mut *role_tx).await?;
    role_tx.commit().await?;
    maint.close().await?;

    let hub_opts = maint_opts.database(HUB_DB_NAME);
    let mut hub_conn = PgConnection::connect_with(&hub_opts).await?;

    let mut schema_tx = hub_conn.begin().await?;
    sqlx::raw_sql(SCHEMA_SQL).execute(&mut *schema_tx).await?;
    schema_tx.commit().await?;

    seed_sandbox_conn(&mut hub_conn).await?;
    hub_conn.close().await?;
    Ok(())
}

pub(crate) async fn seed_sandbox_conn(conn: &mut PgConnection) -> StoreResult<()> {
    let now = hub_proto::now_ms();
    let mut tx = conn.begin().await?;

    sqlx::query(
        "INSERT INTO hub_account (
             account_key, provider, external_id, connector, channel_name,
             name, enabled, require_role, connected_at, meta
         ) VALUES ($1, $2, $3, $4, $5, $6, TRUE, FALSE, $7, $8)
         ON CONFLICT (account_key) DO NOTHING",
    )
    .bind(SANDBOX_ACCOUNT_KEY)
    .bind(HubProvider::Facebook.as_str())
    .bind(SANDBOX_PAGE_ID)
    .bind(ConnectorKind::Pancake.as_str())
    .bind(SANDBOX_CHANNEL)
    .bind(SANDBOX_NAME)
    .bind(now)
    .bind(json!({ "sandbox": true }))
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO hub_thread (
             account_key, thread_id, name, peer, at, snippet, unread
         ) VALUES ($1, $2, $3, $4, $5, $6, TRUE)
         ON CONFLICT (account_key, thread_id) DO NOTHING",
    )
    .bind(SANDBOX_ACCOUNT_KEY)
    .bind(SANDBOX_THREAD_ID)
    .bind(SANDBOX_PEER_NAME)
    .bind(SANDBOX_PEER_ID)
    .bind(now)
    .bind(SANDBOX_MSG_TEXT)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO hub_message (
             account_key, thread_id, message_id, direction, at, text, sender, sender_name
         ) VALUES ($1, $2, $3, 'in', $4, $5, $6, $7)
         ON CONFLICT (account_key, thread_id, message_id) DO NOTHING",
    )
    .bind(SANDBOX_ACCOUNT_KEY)
    .bind(SANDBOX_THREAD_ID)
    .bind(SANDBOX_MSG_ID)
    .bind(now)
    .bind(SANDBOX_MSG_TEXT)
    .bind(SANDBOX_PEER_ID)
    .bind(SANDBOX_PEER_NAME)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}
