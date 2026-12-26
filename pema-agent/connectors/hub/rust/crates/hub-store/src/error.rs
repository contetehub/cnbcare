use hub_proto::HubError;

pub type StoreResult<T> = Result<T, StoreError>;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("a stored value has an unexpected shape: {0}")]
    Json(#[from] serde_json::Error),
    #[error("a stored secret does not open with HUB_SECRET_KEY")]
    Secret,
    #[error("a stored value is not one this version knows: {0}")]
    Corrupt(&'static str),
    #[error("the account is not connected")]
    AccountGone,
}

impl StoreError {
    fn is_transient(&self) -> bool {
        let Self::Database(error) = self else {
            return false;
        };
        match error {
            sqlx::Error::Io(_)
            | sqlx::Error::Tls(_)
            | sqlx::Error::PoolTimedOut
            | sqlx::Error::PoolClosed
            | sqlx::Error::WorkerCrashed => true,
            sqlx::Error::Database(db) => db.code().is_some_and(|code| {
                ["08", "40", "53", "57"]
                    .iter()
                    .any(|class| code.starts_with(class))
            }),
            _ => false,
        }
    }
}

/// Maps the foreign key to `hub_account` onto [`StoreError::AccountGone`].
pub(crate) fn account_write(error: sqlx::Error) -> StoreError {
    match &error {
        sqlx::Error::Database(db) if db.is_foreign_key_violation() => StoreError::AccountGone,
        _ => StoreError::Database(error),
    }
}

impl From<StoreError> for HubError {
    fn from(error: StoreError) -> Self {
        if matches!(error, StoreError::AccountGone) {
            return HubError::conflict("ACCOUNT", "Tài khoản đã ngắt kết nối.");
        }
        tracing::error!(%error, "hub store call failed");
        if error.is_transient() {
            HubError::unavailable("Kho dữ liệu đang bận. Vui lòng thử lại sau ít phút.")
        } else {
            HubError::internal()
        }
    }
}
