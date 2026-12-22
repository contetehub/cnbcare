//! Zalo account store backed by `Store` and `Seal`.
//!
//! `account:<id>` holds settings, `secret:<id>` holds the sealed credential, and `state:<id>`
//! records why a personal account cannot run until a new QR scan.

use serde_json::Value;
use thiserror::Error;
use tracing::error;
use zalo_crypto_store::{Seal, Store, MAX_LIST};
use zalo_domain::{
    AccountConfig, AccountCreate, AccountUpdate, Allowlist, AllowlistMode, ChannelKind,
    GroupAllowlist,
};

pub const ACCOUNT: &str = "account:";
pub const SECRET: &str = "secret:";
pub const STATE: &str = "state:";

#[derive(Debug, Clone, Error)]
#[error("{0}")]
pub struct AccountExistsError(pub String);

#[derive(Debug, Clone, Error)]
pub enum AccountStoreError {
    #[error(transparent)]
    Exists(#[from] AccountExistsError),
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    Storage(String),
}

#[derive(Clone)]
pub struct AccountStore {
    storage: Store,
    seal: Seal,
}

impl AccountStore {
    pub fn new(storage: Store, seal: Seal) -> Self {
        Self { storage, seal }
    }

    pub async fn list(&self) -> Result<Vec<AccountConfig>, String> {
        let rows = self.storage.list(ACCOUNT, MAX_LIST).await?;
        let mut accounts = Vec::with_capacity(rows.len());
        for (_, value) in rows {
            accounts.push(AccountConfig::from_stored_value(value)?);
        }
        Ok(accounts)
    }

    pub async fn get(&self, account_id: &str) -> Result<Option<AccountConfig>, String> {
        let key = format!("{ACCOUNT}{account_id}");
        let value = self.storage.get(&key).await?;
        value.map(AccountConfig::from_stored_value).transpose()
    }

    pub async fn create(&self, body: AccountCreate) -> Result<AccountConfig, AccountStoreError> {
        let normalized = body
            .normalized()
            .map_err(AccountStoreError::Validation)?;
        if self
            .get(&normalized.id)
            .await
            .map_err(AccountStoreError::Storage)?
            .is_some()
        {
            return Err(AccountStoreError::Exists(AccountExistsError(format!(
                "account {} already exists",
                normalized.id
            ))));
        }

        let mode = match normalized.channel {
            ChannelKind::ZaloBot => AllowlistMode::List,
            ChannelKind::ZaloPersonal | ChannelKind::ZaloOa => AllowlistMode::All,
        };
        let allowlist = Allowlist {
            mode,
            user_ids: Vec::new(),
        };
        let group_allowlist = GroupAllowlist {
            mode,
            group_ids: Vec::new(),
        };

        let mut account = AccountConfig::new(normalized.id, normalized.label, normalized.channel);
        account.allowlist = allowlist;
        account.group_allowlist = group_allowlist;

        self.save(&account)
            .await
            .map_err(AccountStoreError::Storage)?;
        Ok(account)
    }

    pub async fn update(
        &self,
        account_id: &str,
        patch: AccountUpdate,
    ) -> Result<Option<AccountConfig>, String> {
        let Some(current) = self.get(account_id).await? else {
            return Ok(None);
        };
        let merged = patch.apply_to(&current)?;
        self.save(&merged).await?;
        Ok(Some(merged))
    }

    pub async fn delete(&self, account_id: &str) -> Result<bool, String> {
        let _ = self.storage.delete(&format!("{SECRET}{account_id}")).await?;
        let _ = self.storage.delete(&format!("{STATE}{account_id}")).await?;
        self.storage.delete(&format!("{ACCOUNT}{account_id}")).await
    }

    pub async fn state(&self, account_id: &str) -> Result<Option<String>, String> {
        let value = self.storage.get(&format!("{STATE}{account_id}")).await?;
        Ok(value.and_then(|v| v.as_str().map(str::to_string)))
    }

    pub async fn set_state(&self, account_id: &str, state: Option<&str>) -> Result<(), String> {
        let key = format!("{STATE}{account_id}");
        match state {
            None => {
                let _ = self.storage.delete(&key).await?;
                Ok(())
            }
            Some(s) => self.storage.put(&key, &Value::String(s.to_string())).await,
        }
    }

    pub async fn has_secret(&self, account_id: &str) -> Result<bool, String> {
        Ok(self
            .storage
            .get(&format!("{SECRET}{account_id}"))
            .await?
            .is_some())
    }

    pub async fn set_secret(&self, account_id: &str, secret: Option<&str>) -> Result<(), String> {
        let key = format!("{SECRET}{account_id}");
        let trimmed = secret.map(str::trim).filter(|s| !s.is_empty());
        match trimmed {
            None => {
                let _ = self.storage.delete(&key).await?;
                Ok(())
            }
            Some(clear) => {
                let sealed = self.seal.encrypt(clear);
                self.storage.put(&key, &Value::String(sealed)).await
            }
        }
    }

    pub async fn secret(&self, account_id: &str) -> Result<Option<String>, String> {
        let key = format!("{SECRET}{account_id}");
        let value = self.storage.get(&key).await?;
        let Some(sealed) = value.as_ref().and_then(Value::as_str) else {
            return Ok(None);
        };
        match self.seal.decrypt(sealed) {
            Ok(clear) => Ok(Some(clear)),
            Err(_) => {
                error!(
                    account_id = %account_id,
                    "the stored credential of account {} does not open; was the key changed?",
                    account_id
                );
                Ok(None)
            }
        }
    }

    /// Replaces a stored credential only while it is still one that `same` accepts. `Ok(false)`:
    /// it was deleted or replaced by another one, and stays as it is.
    pub async fn renew_secret<F>(
        &self,
        account_id: &str,
        secret: &str,
        same: F,
    ) -> Result<bool, String>
    where
        F: Fn(&str) -> bool,
    {
        let key = format!("{SECRET}{account_id}");
        let Some(stored) = self.storage.get(&key).await? else {
            return Ok(false);
        };
        let current = stored
            .as_str()
            .and_then(|sealed| self.seal.decrypt(sealed).ok());
        if !current.is_some_and(|clear| same(&clear)) {
            return Ok(false);
        }
        let sealed = Value::String(self.seal.encrypt(secret));
        if self.storage.swap(&key, &stored, &sealed).await? {
            Ok(true)
        } else {
            Err("the stored credential changed while it was being renewed".to_string())
        }
    }

    async fn save(&self, account: &AccountConfig) -> Result<(), String> {
        let value = serde_json::to_value(account)
            .map_err(|err| format!("failed to serialize AccountConfig: {err}"))?;
        self.storage
            .put(&format!("{ACCOUNT}{}", account.id), &value)
            .await
    }
}
