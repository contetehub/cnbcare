use hub_proto::{ConnectorKind, HubProvider, SANDBOX_ACCOUNT_KEY};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::Row;

use crate::error::{StoreError, StoreResult};
use crate::seal::Seal;
use crate::store::HubStore;
use crate::types::{ProviderConfig, StoredAccount};

const ACCOUNT_COLS: &str = "account_key, provider, external_id, connector, channel_name, name, alias, \
     token_box, refresh_box, expires_at, enabled, require_role, connected_at, meta";

impl HubStore {
    pub async fn list_configs(&self) -> StoreResult<Vec<ProviderConfig>> {
        let rows = sqlx::query(
            "SELECT provider, app_id, origin, auth_url, secret_box, verify_box, extra
             FROM hub_provider_config
             ORDER BY provider ASC",
        )
        .fetch_all(&self.pool)
        .await?;

        rows.into_iter()
            .map(|row| row_to_config(&self.seal, row))
            .collect()
    }

    pub async fn upsert_config(&self, cfg: &ProviderConfig) -> StoreResult<()> {
        let secret_box = self.seal.seal_opt(cfg.secret.as_deref())?;
        let verify_box = self.seal.seal_opt(cfg.verify.as_deref())?;

        sqlx::query(
            "INSERT INTO hub_provider_config (
                 provider, app_id, origin, auth_url, secret_box, verify_box, extra, updated_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, now())
             ON CONFLICT (provider) DO UPDATE SET
                 app_id     = EXCLUDED.app_id,
                 origin     = EXCLUDED.origin,
                 auth_url   = EXCLUDED.auth_url,
                 secret_box = CASE
                     WHEN EXCLUDED.secret_box IS NOT NULL THEN EXCLUDED.secret_box
                     WHEN hub_provider_config.app_id = EXCLUDED.app_id THEN hub_provider_config.secret_box
                     ELSE NULL
                 END,
                 verify_box = CASE
                     WHEN EXCLUDED.verify_box IS NOT NULL THEN EXCLUDED.verify_box
                     WHEN hub_provider_config.app_id = EXCLUDED.app_id THEN hub_provider_config.verify_box
                     ELSE NULL
                 END,
                 extra      = EXCLUDED.extra,
                 updated_at = now()",
        )
        .bind(cfg.provider.as_str())
        .bind(&cfg.id)
        .bind(&cfg.origin)
        .bind(&cfg.auth_url)
        .bind(secret_box)
        .bind(verify_box)
        .bind(&cfg.extra)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    pub async fn list_accounts(
        &self,
        connector: Option<ConnectorKind>,
    ) -> StoreResult<Vec<StoredAccount>> {
        let sql = format!(
            "SELECT {ACCOUNT_COLS}
             FROM hub_account
             WHERE ($1::TEXT IS NULL OR connector = $1)
             ORDER BY connected_at ASC, account_key ASC"
        );
        let rows = sqlx::query(&sql)
            .bind(connector.map(ConnectorKind::as_str))
            .fetch_all(&self.pool)
            .await?;

        rows.into_iter()
            .map(|row| row_to_account(&self.seal, row))
            .collect()
    }

    pub async fn get_account(&self, account_key: &str) -> StoreResult<Option<StoredAccount>> {
        let sql = format!(
            "SELECT {ACCOUNT_COLS}
             FROM hub_account
             WHERE account_key = $1"
        );
        let row = sqlx::query(&sql)
            .bind(account_key)
            .fetch_optional(&self.pool)
            .await?;

        row.map(|r| row_to_account(&self.seal, r)).transpose()
    }

    pub async fn get_account_by_channel(
        &self,
        channel_name: &str,
    ) -> StoreResult<Option<StoredAccount>> {
        let sql = format!(
            "SELECT {ACCOUNT_COLS}
             FROM hub_account
             WHERE channel_name = $1"
        );
        let row = sqlx::query(&sql)
            .bind(channel_name)
            .fetch_optional(&self.pool)
            .await?;

        row.map(|r| row_to_account(&self.seal, r)).transpose()
    }

    pub async fn upsert_account(&self, acc: &StoredAccount) -> StoreResult<()> {
        let token_box = self.seal.seal_opt(acc.token.as_deref())?;
        let refresh_box = self.seal.seal_opt(acc.refresh.as_deref())?;

        sqlx::query(
            "INSERT INTO hub_account (
                 account_key, provider, external_id, connector, channel_name, name, alias,
                 token_box, refresh_box, expires_at, enabled, require_role, connected_at, meta,
                 updated_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, now())
             ON CONFLICT (account_key) DO UPDATE SET
                 provider     = EXCLUDED.provider,
                 external_id  = EXCLUDED.external_id,
                 connector    = EXCLUDED.connector,
                 channel_name = EXCLUDED.channel_name,
                 name         = EXCLUDED.name,
                 alias        = COALESCE(EXCLUDED.alias, hub_account.alias),
                 token_box    = CASE
                     WHEN EXCLUDED.token_box IS NOT NULL THEN EXCLUDED.token_box
                     ELSE hub_account.token_box
                 END,
                 refresh_box  = CASE
                     WHEN EXCLUDED.token_box IS NOT NULL THEN COALESCE(EXCLUDED.refresh_box, hub_account.refresh_box)
                     ELSE hub_account.refresh_box
                 END,
                 expires_at   = CASE
                     WHEN EXCLUDED.token_box IS NOT NULL THEN EXCLUDED.expires_at
                     ELSE hub_account.expires_at
                 END,
                 enabled      = EXCLUDED.enabled,
                 require_role = EXCLUDED.require_role,
                 meta         = EXCLUDED.meta,
                 updated_at   = now()",
        )
        .bind(&acc.account_key)
        .bind(acc.provider.as_str())
        .bind(&acc.id)
        .bind(acc.connector.as_str())
        .bind(&acc.channel_name)
        .bind(&acc.name)
        .bind(&acc.alias)
        .bind(token_box)
        .bind(refresh_box)
        .bind(acc.expires_at)
        .bind(acc.enabled)
        .bind(acc.require_role)
        .bind(acc.connected_at)
        .bind(&acc.meta)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    pub async fn set_account_enabled(
        &self,
        account_key: &str,
        label: Option<&str>,
        enabled: Option<bool>,
    ) -> StoreResult<Option<StoredAccount>> {
        let update_alias = label.is_some();
        let normalized_alias = label.map(str::trim).filter(|s| !s.is_empty());
        let sql = format!(
            "UPDATE hub_account
             SET
                 alias      = CASE WHEN $2 THEN $3 ELSE alias END,
                 enabled    = COALESCE($4, enabled),
                 updated_at = now()
             WHERE account_key = $1
             RETURNING {ACCOUNT_COLS}"
        );
        let row = sqlx::query(&sql)
            .bind(account_key)
            .bind(update_alias)
            .bind(normalized_alias)
            .bind(enabled)
            .fetch_optional(&self.pool)
            .await?;

        row.map(|r| row_to_account(&self.seal, r)).transpose()
    }

    pub async fn set_account_tokens(
        &self,
        account_key: &str,
        token: &str,
        refresh: Option<&str>,
        expires_at: Option<i64>,
    ) -> StoreResult<Option<StoredAccount>> {
        let token_box = self.seal.seal(token)?;
        let refresh_box = self.seal.seal_opt(refresh)?;
        let sql = format!(
            "UPDATE hub_account
             SET
                 token_box   = $2,
                 refresh_box = COALESCE($3, refresh_box),
                 expires_at  = $4,
                 updated_at  = now()
             WHERE account_key = $1
             RETURNING {ACCOUNT_COLS}"
        );
        let row = sqlx::query(&sql)
            .bind(account_key)
            .bind(token_box)
            .bind(refresh_box)
            .bind(expires_at)
            .fetch_optional(&self.pool)
            .await?;

        row.map(|r| row_to_account(&self.seal, r)).transpose()
    }

    pub async fn delete_account(&self, account_key: &str) -> StoreResult<bool> {
        if account_key == SANDBOX_ACCOUNT_KEY {
            return Ok(false);
        }
        let res = sqlx::query("DELETE FROM hub_account WHERE account_key = $1")
            .bind(account_key)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }
}

fn row_to_config(seal: &Seal, row: PgRow) -> StoreResult<ProviderConfig> {
    let provider_str: String = row.try_get("provider")?;
    let provider = HubProvider::parse(&provider_str)
        .ok_or(StoreError::Corrupt("hub_provider_config.provider"))?;
    let secret_box: Option<String> = row.try_get("secret_box")?;
    let verify_box: Option<String> = row.try_get("verify_box")?;

    Ok(ProviderConfig {
        provider,
        id: row.try_get("app_id")?,
        origin: row.try_get("origin")?,
        auth_url: row.try_get("auth_url")?,
        secret: seal.open_opt(secret_box.as_deref())?,
        verify: seal.open_opt(verify_box.as_deref())?,
        extra: row.try_get::<Value, _>("extra")?,
    })
}

fn row_to_account(seal: &Seal, row: PgRow) -> StoreResult<StoredAccount> {
    let provider_str: String = row.try_get("provider")?;
    let provider =
        HubProvider::parse(&provider_str).ok_or(StoreError::Corrupt("hub_account.provider"))?;
    let connector_str: String = row.try_get("connector")?;
    let connector = ConnectorKind::parse(&connector_str)
        .ok_or(StoreError::Corrupt("hub_account.connector"))?;
    let token_box: Option<String> = row.try_get("token_box")?;
    let refresh_box: Option<String> = row.try_get("refresh_box")?;

    Ok(StoredAccount {
        account_key: row.try_get("account_key")?,
        provider,
        id: row.try_get("external_id")?,
        connector,
        channel_name: row.try_get("channel_name")?,
        name: row.try_get("name")?,
        alias: row.try_get("alias")?,
        token: seal.open_opt(token_box.as_deref())?,
        refresh: seal.open_opt(refresh_box.as_deref())?,
        expires_at: row.try_get("expires_at")?,
        enabled: row.try_get("enabled")?,
        require_role: row.try_get("require_role")?,
        connected_at: row.try_get("connected_at")?,
        meta: row.try_get::<Value, _>("meta")?,
    })
}
