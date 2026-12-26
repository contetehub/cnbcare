use std::sync::Arc;
use std::time::Duration;

use hub_pancake::PancakeService;
use hub_proto::ConnectorKind;
use hub_store::{HubStore, StoredAccount};
use hub_tiktok::TikTokService;
use tokio::sync::Notify;

use crate::auth::AdminAuth;
use crate::config::Config;

const AGENT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const AGENT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const PHOTO_FETCH_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub store: HubStore,
    pub pancake: PancakeService,
    pub tiktok: TikTokService,
    pub admin_auth: AdminAuth,
    /// Luôn dùng `.no_proxy()` để gọi trực tiếp tới `AGENT_URL` trong mạng nội bộ.
    pub agent_http: reqwest::Client,
    /// Client tải ảnh từ URL ngoài (tôn trọng `HTTPS_PROXY` qua egress).
    pub external_http: reqwest::Client,
    pub outbox_notify: Arc<Notify>,
    pub registrar_notify: Arc<Notify>,
}

impl AppState {
    pub fn new(
        config: Config,
        store: HubStore,
        pancake: PancakeService,
        tiktok: TikTokService,
    ) -> anyhow::Result<Self> {
        let admin_auth = AdminAuth::new(&config.agent_url)?;
        let agent_http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(AGENT_CONNECT_TIMEOUT)
            .timeout(AGENT_REQUEST_TIMEOUT)
            .build()?;
        let external_http = reqwest::Client::builder()
            .connect_timeout(AGENT_CONNECT_TIMEOUT)
            .timeout(PHOTO_FETCH_TIMEOUT)
            .build()?;

        Ok(Self {
            config: Arc::new(config),
            store,
            pancake,
            tiktok,
            admin_auth,
            agent_http,
            external_http,
            outbox_notify: Arc::new(Notify::new()),
            registrar_notify: Arc::new(Notify::new()),
        })
    }

    /// Tìm tài khoản thuộc `connector` theo `account_key`, `id` (page_id), `channel_name` hoặc hậu tố sau `<connector>-`.
    pub async fn resolve_account(
        &self,
        connector: ConnectorKind,
        identifier: &str,
    ) -> hub_store::StoreResult<Option<StoredAccount>> {
        let needle = identifier.trim();
        if needle.is_empty() {
            return Ok(None);
        }

        if let Some(acc) = self.store.get_account(needle).await? {
            if acc.connector == connector {
                return Ok(Some(acc));
            }
        }

        if let Some(acc) = self.store.get_account_by_channel(needle).await? {
            if acc.connector == connector {
                return Ok(Some(acc));
            }
        }

        let prefixed = format!("{}-{}", connector.as_str(), needle);
        if let Some(acc) = self.store.get_account_by_channel(&prefixed).await? {
            if acc.connector == connector {
                return Ok(Some(acc));
            }
        }

        let accounts = self.store.list_accounts(Some(connector)).await?;
        Ok(accounts
            .into_iter()
            .find(|acc| acc.id == needle || short_account_id(acc) == needle))
    }
}

/// Mã ngắn của tài khoản để ghép kênh `<plugin>-<id>` khớp `connectors/hub/ui/src/client.ts`.
pub fn short_account_id(acc: &StoredAccount) -> String {
    let prefix = format!("{}-", acc.connector.as_str());
    acc.channel_name
        .strip_prefix(&prefix)
        .unwrap_or(&acc.id)
        .to_string()
}

pub fn max_text_chars_for(connector: ConnectorKind) -> usize {
    match connector {
        ConnectorKind::Pancake => 2000,
        ConnectorKind::Tiktok => 1000,
    }
}
