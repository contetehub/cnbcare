use sha2::{Digest, Sha256};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;

use crate::error::{StoreError, StoreResult};
use crate::migrate::seed_sandbox_conn;
use crate::seal::Seal;

const DEV_KEY_SALT: &str = "pema-hub-dev-fallback-key-v1";
const MAX_POOL_CONNECTIONS: u32 = 16;

#[derive(Clone, Debug)]
pub struct HubStore {
    pub(crate) pool: PgPool,
    pub(crate) seal: Seal,
}

impl HubStore {
    pub async fn connect(db_url: &str, secret_key_hex_or_empty: &str) -> StoreResult<Self> {
        let seal = if secret_key_hex_or_empty.trim().is_empty() {
            let mut hasher = Sha256::new();
            hasher.update(db_url.as_bytes());
            hasher.update(DEV_KEY_SALT.as_bytes());
            let derived = hex::encode(hasher.finalize());
            Seal::new(&derived).map_err(|_| StoreError::Secret)?
        } else {
            Seal::new(secret_key_hex_or_empty).map_err(|_| StoreError::Secret)?
        };

        let pool = PgPoolOptions::new()
            .max_connections(MAX_POOL_CONNECTIONS)
            .connect(db_url)
            .await?;

        let mut conn = pool.acquire().await?;
        seed_sandbox_conn(&mut conn).await?;

        Ok(Self { pool, seal })
    }

    pub async fn ping(&self) -> StoreResult<()> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }
}
