//! Runtime state, connector/channel lifecycle, `TurnSectionProvider` (`"channel_rules"`),
//! `PreToolHook`s (`"channel_tools"` for `connectors`, `"zalo_channel_tools"` for `zalo_tools`),
//! and startup `"restore"` background job for `connectors`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration as StdDuration, Instant};

use agent_proto::{
    valid_channel_name, ChannelAdapter, HookContext, ObservedMessage, PluginContext,
    PluginJobRunner, PreToolHook, PromptEnv, ServiceHub, ToolDecision, ToolSpecMeta, TurnInfo,
    TurnSectionProvider, THREAD_TYPE,
};
use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use regex::Regex;
use serde::Serialize;
use serde_json::{json, Map, Value};
use thiserror::Error;
use tokio::sync::Mutex;
use tracing::warn;

use crate::connectors::assignments::{AssignmentStore, ChannelMode, NotReady};
use crate::connectors::channel::{ChannelSettings, ConnectorChannel, ConnectorKeyLookup};
use crate::connectors::owners::{
    is_owner, normalize_owners, ops_channel_name, validate_owners, OpsOwner, OwnerChannel,
    OPS_CHANNEL_PREFIX, OPS_OWNERS_KEY,
};
use crate::connectors::signing::new_key;
use crate::send_guard::DraftView;
use crate::quick_connect::{
    lookup_service, text_triggers_tag_all, QuickConnectStore, QC_CHANNEL_PREFIX,
    QUICK_CONNECT_SERVICE,
};

pub const SEEN_EVERY_S: f64 = 60.0;
pub(super) const MAX_STORAGE_LIST: usize = 1000;
pub(super) const CONNECTOR_PREFIX: &str = "connector:";
pub(super) const CHANNEL_PREFIX: &str = "channel:";
const PLUGIN_NAME: &str = "connectors";
const ASSIGNMENTS_RETRY: StdDuration = StdDuration::from_secs(5);

pub fn connector_name_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z0-9][a-z0-9_-]{0,31}$").expect("valid connector regex"))
}

/// Connector names that would let an external connector own an internal channel family:
/// `http` / `http-*` (dashboard chat, e.g. `http-ops`), `cli` / `cli-*`, `qc-*` (Quick Connect),
/// `ops-*` (owner channels, chosen by code from the owner list, L4).
/// Channel names pick the staff role (L4), so an outside connector must never claim these.
/// `assignments` is a static segment of the admin routes, next to `/:name/...`.
const RESERVED_CONNECTOR_NAMES: &[&str] = &["http", "cli", "qc", "ops", "assignments"];

/// Reserved names, plus any name inside the `ops-*` family: a connector `ops-x` would otherwise
/// own channels `ops-x-*`, which are owner channel names.
fn is_reserved_connector_name(name: &str) -> bool {
    RESERVED_CONNECTOR_NAMES.contains(&name) || name.starts_with(OPS_CHANNEL_PREFIX)
}

pub fn is_valid_connector_name(name: &str) -> bool {
    connector_name_regex().is_match(name) && !is_reserved_connector_name(name)
}

/// A connector may register only the channel named like itself or starting with `<connector>-`.
pub fn owns_channel(connector: &str, channel: &str) -> bool {
    if is_reserved_connector_name(connector) {
        return false;
    }
    channel == connector
        || channel
            .strip_prefix(connector)
            .is_some_and(|rest| rest.starts_with('-'))
}

fn now_iso_seconds() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, false)
}

#[derive(Debug, Error)]
#[error("{message}")]
pub struct ConnectorError {
    pub status: u16,
    pub message: String,
}

impl ConnectorError {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ChannelSummary {
    pub name: String,
    pub seen_at: Option<String>,
    pub markdown: bool,
    pub max_text_chars: Option<usize>,
    pub listening: bool,
}

/// A base connector channel an owner may be set on (`GET /ops-owners`).
#[derive(Debug, Clone, Serialize)]
pub struct OpsChannelOption {
    pub name: String,
    pub connector: String,
    pub listening: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConnectorSummary {
    pub name: String,
    pub created_at: Option<String>,
    pub revoked: bool,
    pub revoked_at: Option<String>,
    pub disabled: bool,
    pub disabled_at: Option<String>,
    pub channels: Vec<ChannelSummary>,
}

/// Shared runtime state backing the `connectors` plugin routes, hooks, prompt section, and restore job.
pub struct ConnectorsState {
    ctx: PluginContext,
    services: Arc<ServiceHub>,
    channels: RwLock<HashMap<String, Arc<ConnectorChannel>>>,
    seen_written: RwLock<HashMap<String, Instant>>,
    /// Owner list (RAM copy of storage key `ops:owners`); empty = owner channels off.
    ops_owners: RwLock<Vec<OpsOwner>>,
    /// Registered owner channels by name (`ops-<base>`).
    owner_channels: RwLock<HashMap<String, Arc<OwnerChannel>>>,
    /// Role of each channel (RAM copy of the `assign:*` keys).
    pub(super) assignments: RwLock<AssignmentStore>,
    pub(super) op_lock: Mutex<()>,
}

impl ConnectorsState {
    pub fn new(ctx: PluginContext) -> Self {
        let services = ctx.services.clone();
        Self {
            ctx,
            services,
            channels: RwLock::new(HashMap::new()),
            seen_written: RwLock::new(HashMap::new()),
            ops_owners: RwLock::new(Vec::new()),
            owner_channels: RwLock::new(HashMap::new()),
            assignments: RwLock::new(AssignmentStore::default()),
            op_lock: Mutex::new(()),
        }
    }

    // ------------------------------------------------------------------------
    // Owner channels (`ops-<base>`), L4 / L7 (e)
    // ------------------------------------------------------------------------

    /// Loads the owner list from storage into RAM (at plugin registration). A missing or broken
    /// record leaves the list empty, i.e. the feature off.
    pub async fn load_ops_owners(&self) {
        let owners = match self.ctx.storage.get(OPS_OWNERS_KEY).await {
            Ok(Some(value)) => value
                .get("owners")
                .cloned()
                .and_then(|v| serde_json::from_value::<Vec<OpsOwner>>(v).ok())
                .map(normalize_owners)
                .filter(|list| validate_owners(list).is_ok())
                .unwrap_or_else(|| {
                    warn!("the stored owner list is unreadable; owner channels stay off");
                    Vec::new()
                }),
            Ok(None) => Vec::new(),
            Err(err) => {
                warn!(error = %err, "the owner list could not be loaded; owner channels stay off");
                Vec::new()
            }
        };
        *self.ops_owners.write().unwrap_or_else(|e| e.into_inner()) = owners;
    }

    /// Current owner list (RAM copy).
    pub fn ops_owners(&self) -> Vec<OpsOwner> {
        self.ops_owners
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Replaces the whole owner list (dashboard only): validates (422), stores under
    /// `ops:owners`, updates RAM, then registers / unregisters `ops-*` channels to match.
    pub async fn set_ops_owners(
        &self,
        owners: Vec<OpsOwner>,
    ) -> Result<Vec<OpsOwner>, ConnectorError> {
        let owners = normalize_owners(owners);
        validate_owners(&owners).map_err(|detail| ConnectorError::new(422, detail))?;

        let _guard = self.op_lock.lock().await;
        self.ctx
            .storage
            .put(OPS_OWNERS_KEY, &json!({ "owners": owners }))
            .await
            .map_err(|e| ConnectorError::new(500, format!("Không lưu được danh sách chủ: {e}")))?;
        *self.ops_owners.write().unwrap_or_else(|e| e.into_inner()) = owners.clone();
        self.sync_owner_channels().await;
        Ok(owners)
    }

    /// Base connector channels an owner may be set on: every stored channel row, with whether
    /// it is currently listening.
    pub async fn ops_channel_options(&self) -> Result<Vec<OpsChannelOption>, ConnectorError> {
        let mut out: Vec<OpsChannelOption> = self
            .channel_rows()
            .await?
            .into_iter()
            .filter(|(name, _)| !name.starts_with(OPS_CHANNEL_PREFIX))
            .map(|(name, row)| OpsChannelOption {
                listening: self.channel_by_name(&name).is_some_and(|ch| ch.listening()),
                connector: row
                    .get("connector")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                name,
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// The registered owner channel `name` (`ops-<base>`), if any.
    pub fn owner_channel(&self, name: &str) -> Option<Arc<OwnerChannel>> {
        self.owner_channels
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .cloned()
    }

    /// Tells the owner, in their own private chat, that a draft waits for approval. Sends only
    /// when `ch` is a registered `ops-*` channel and `conv` is a listed owner of its base channel
    /// (a private chat is keyed by the owner's user id). Code-written text
    /// (`draft_notice_text`), sent through the base channel with delivery id `draft:<id>`; not
    /// counted against the send caps. Returns `true` once the connector took the message.
    pub async fn notify_owner_draft(&self, ch: &str, conv: &str, d: &DraftView) -> bool {
        let Some(base) = ch.strip_prefix(OPS_CHANNEL_PREFIX) else {
            return false;
        };
        let Some(owner_ch) = self.owner_channel(ch) else {
            return false;
        };
        if !is_owner(&self.ops_owners(), base, conv) {
            return false;
        }
        let text = crate::send_guard::draft_notice_text(d);
        let mut metadata = BTreeMap::new();
        metadata.insert(THREAD_TYPE.to_string(), "user".to_string());
        match owner_ch
            .base()
            .send_proactive_message(&format!("draft:{}", d.id), conv, &text, metadata)
            .await
        {
            Ok(_) => true,
            Err(err) => {
                warn!(channel = %ch, draft_id = %d.id, error = %err, "the draft notice was not delivered to the owner");
                false
            }
        }
    }

    /// Makes the registered `ops-*` channels match the owner list and the live base channels:
    /// one owner channel per live base channel that has at least one owner. Callers hold
    /// `op_lock` (or run at a point where no other lifecycle change can interleave).
    async fn sync_owner_channels(&self) {
        let wanted_bases: HashSet<String> = self
            .ops_owners()
            .into_iter()
            .map(|o| o.channel)
            .collect();

        // Plan without holding a std lock across `.await`.
        let (to_drop, to_add) = {
            let channels = self.channels.read().unwrap_or_else(|e| e.into_inner());
            let owners = self.owner_channels.read().unwrap_or_else(|e| e.into_inner());
            let to_drop: Vec<String> = owners
                .iter()
                .filter(|(_, oc)| {
                    let base_name = oc.base().name();
                    !wanted_bases.contains(base_name)
                        || !channels
                            .get(base_name)
                            .is_some_and(|live| Arc::ptr_eq(live, oc.base()))
                })
                .map(|(name, _)| name.clone())
                .collect();
            let to_add: Vec<Arc<ConnectorChannel>> = wanted_bases
                .iter()
                .filter_map(|base| channels.get(base))
                .filter(|live| {
                    let ops_name = ops_channel_name(live.name());
                    to_drop.contains(&ops_name) || !owners.contains_key(&ops_name)
                })
                .cloned()
                .collect();
            (to_drop, to_add)
        };

        for name in to_drop {
            let removed = self
                .owner_channels
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&name);
            if removed.is_some() {
                let _ = self.ctx.channels.unregister_channel(PLUGIN_NAME, &name).await;
            }
        }

        for base in to_add {
            let owner_ch = Arc::new(OwnerChannel::new(base));
            let name = owner_ch.name().to_string();
            match self
                .ctx
                .channels
                .register_channel(PLUGIN_NAME, owner_ch.clone())
                .await
            {
                Ok(()) => {
                    self.owner_channels
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(name, owner_ch);
                }
                Err(err) => {
                    warn!(channel = %name, error = %err, "the owner channel was not registered");
                }
            }
        }
    }

    pub fn ctx(&self) -> &PluginContext {
        &self.ctx
    }

    pub fn services(&self) -> &Arc<ServiceHub> {
        &self.services
    }

    pub(crate) fn quick_connect(&self) -> Option<Arc<QuickConnectStore>> {
        lookup_service::<QuickConnectStore>(&self.services, QUICK_CONNECT_SERVICE)
    }

    /// Phanh cho tin gửi đi (`crate::send_guard`), nằm trong store Kết nối nhanh của plugin `web`.
    /// `None` khi plugin `web` chưa bật: công cụ gửi của agent phải từ chối, không gửi bỏ qua phanh.
    pub(crate) fn send_guard(&self) -> Option<Arc<crate::send_guard::SendGuard>> {
        self.quick_connect().map(|store| store.send_guard())
    }

    /// Creates a new connector, seals its key in storage, and returns the plaintext key once.
    pub async fn create(&self, name: &str) -> Result<String, ConnectorError> {
        let _guard = self.op_lock.lock().await;
        let storage_key = format!("{CONNECTOR_PREFIX}{name}");
        if self
            .ctx
            .storage
            .get(&storage_key)
            .await
            .map_err(|e| ConnectorError::new(500, format!("Lỗi lưu trữ: {e}")))?
            .is_some()
        {
            return Err(ConnectorError::new(
                409,
                "Tên connector đã dùng (kể cả connector đã thu hồi).",
            ));
        }

        let key = new_key();
        let sealed = self.ctx.encrypt(&key).map_err(|_| {
            ConnectorError::new(
                409,
                "Agent chưa có khóa bí mật để mã hóa (chạy bằng agent serve).",
            )
        })?;

        let row = json!({
            "key_sealed": sealed,
            "created_at": now_iso_seconds(),
            "revoked_at": Value::Null,
        });
        self.ctx
            .storage
            .put(&storage_key, &row)
            .await
            .map_err(|e| ConnectorError::new(500, format!("Không lưu được connector: {e}")))?;

        Ok(key)
    }

    /// Returns the connector's decrypted key, or `None` if unknown, revoked, or disabled.
    pub async fn key(&self, name: &str) -> Option<String> {
        let storage_key = format!("{CONNECTOR_PREFIX}{name}");
        let row = match self.ctx.storage.get(&storage_key).await {
            Ok(Some(Value::Object(map))) => map,
            _ => return None,
        };
        if is_truthy_str(row.get("revoked_at")) || is_truthy_str(row.get("disabled_at")) {
            return None;
        }
        let sealed = row.get("key_sealed").and_then(Value::as_str)?;
        match self.ctx.decrypt(sealed) {
            Ok(k) => Some(k),
            Err(err) => {
                warn!(connector = %name, error = %err, "the key of connector cannot be read");
                None
            }
        }
    }

    /// Revokes a connector and removes all of its channels from hub and storage.
    pub async fn revoke(&self, name: &str) -> Result<bool, ConnectorError> {
        let _guard = self.op_lock.lock().await;
        let storage_key = format!("{CONNECTOR_PREFIX}{name}");
        let Some(Value::Object(mut row)) = self
            .ctx
            .storage
            .get(&storage_key)
            .await
            .map_err(|e| ConnectorError::new(500, format!("Lỗi lưu trữ: {e}")))?
        else {
            return Ok(false);
        };

        if !is_truthy_str(row.get("revoked_at")) {
            row.insert("revoked_at".to_string(), Value::String(now_iso_seconds()));
            self.ctx
                .storage
                .put(&storage_key, &Value::Object(row))
                .await
                .map_err(|e| ConnectorError::new(500, format!("Không cập nhật được connector: {e}")))?;
        }

        for (channel, settings_map) in self.channel_rows().await? {
            if settings_map.get("connector").and_then(Value::as_str) == Some(name) {
                self.drop_channel(&channel).await;
                let _ = self
                    .ctx
                    .storage
                    .delete(&format!("{CHANNEL_PREFIX}{channel}"))
                    .await;
            }
        }
        Ok(true)
    }

    /// Switches a connector off or on while preserving its key and stored channel rows.
    pub async fn set_enabled(
        self: &Arc<Self>,
        name: &str,
        enabled: bool,
    ) -> Result<bool, ConnectorError> {
        let _guard = self.op_lock.lock().await;
        let storage_key = format!("{CONNECTOR_PREFIX}{name}");
        let Some(Value::Object(mut row)) = self
            .ctx
            .storage
            .get(&storage_key)
            .await
            .map_err(|e| ConnectorError::new(500, format!("Lỗi lưu trữ: {e}")))?
        else {
            return Ok(false);
        };

        if is_truthy_str(row.get("revoked_at")) {
            return Err(ConnectorError::new(
                409,
                "Connector đã thu hồi, không bật lại được.",
            ));
        }

        row.insert(
            "disabled_at".to_string(),
            if enabled {
                Value::Null
            } else {
                Value::String(now_iso_seconds())
            },
        );
        self.ctx
            .storage
            .put(&storage_key, &Value::Object(row))
            .await
            .map_err(|e| ConnectorError::new(500, format!("Không cập nhật được connector: {e}")))?;

        for (channel, settings_map) in self.channel_rows().await? {
            if settings_map.get("connector").and_then(Value::as_str) != Some(name) {
                continue;
            }
            if !enabled {
                self.drop_channel(&channel).await;
            } else if !self.has_channel(&channel) && owns_channel(name, &channel) {
                if let Some(settings) = settings_from_map(&settings_map) {
                    self.install_channel(&channel, settings).await?;
                }
            }
        }
        Ok(true)
    }

    /// Deletes a connector that is disabled or revoked along with its channels.
    pub async fn remove(&self, name: &str) -> Result<bool, ConnectorError> {
        let _guard = self.op_lock.lock().await;
        let storage_key = format!("{CONNECTOR_PREFIX}{name}");
        let Some(Value::Object(row)) = self
            .ctx
            .storage
            .get(&storage_key)
            .await
            .map_err(|e| ConnectorError::new(500, format!("Lỗi lưu trữ: {e}")))?
        else {
            return Ok(false);
        };

        if !(is_truthy_str(row.get("revoked_at")) || is_truthy_str(row.get("disabled_at"))) {
            return Err(ConnectorError::new(
                409,
                "Tắt hoặc thu hồi connector trước khi xóa.",
            ));
        }

        for (channel, settings_map) in self.channel_rows().await? {
            if settings_map.get("connector").and_then(Value::as_str) == Some(name) {
                self.drop_channel(&channel).await;
                let _ = self
                    .ctx
                    .storage
                    .delete(&format!("{CHANNEL_PREFIX}{channel}"))
                    .await;
            }
        }

        self.ctx
            .storage
            .delete(&storage_key)
            .await
            .map_err(|e| ConnectorError::new(500, format!("Không xóa được connector: {e}")))?;
        Ok(true)
    }

    /// Lists all connectors and their registered channels for the admin UI (never includes keys).
    pub async fn connectors(&self) -> Result<Vec<ConnectorSummary>, ConnectorError> {
        let channel_rows = self.channel_rows().await?;
        let connector_rows = self
            .ctx
            .storage
            .list(CONNECTOR_PREFIX, MAX_STORAGE_LIST)
            .await
            .map_err(|e| ConnectorError::new(500, format!("Lỗi lưu trữ: {e}")))?;

        let mut shown = Vec::with_capacity(connector_rows.len());
        for (raw_key, value) in connector_rows {
            let Value::Object(row) = value else {
                continue;
            };
            let name = raw_key
                .strip_prefix(CONNECTOR_PREFIX)
                .unwrap_or(&raw_key)
                .to_string();

            let mut channels = Vec::new();
            for (ch_name, ch_map) in &channel_rows {
                if ch_map.get("connector").and_then(Value::as_str) != Some(name.as_str()) {
                    continue;
                }
                let listening = self
                    .channel_by_name(ch_name)
                    .is_some_and(|ch| ch.listening());
                channels.push(ChannelSummary {
                    name: ch_name.clone(),
                    seen_at: ch_map
                        .get("seen_at")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    markdown: ch_map
                        .get("markdown")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    max_text_chars: ch_map
                        .get("max_text_chars")
                        .and_then(Value::as_u64)
                        .map(|n| n as usize),
                    listening,
                });
            }

            let revoked_at = row
                .get("revoked_at")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let disabled_at = row
                .get("disabled_at")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            shown.push(ConnectorSummary {
                name,
                created_at: row
                    .get("created_at")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                revoked: revoked_at.is_some(),
                revoked_at,
                disabled: disabled_at.is_some(),
                disabled_at,
                channels,
            });
        }
        Ok(shown)
    }

    pub async fn observe(&self, message: ObservedMessage) {
        self.ctx.channels.observe(message).await;
    }

    pub fn channel_by_name(&self, name: &str) -> Option<Arc<ConnectorChannel>> {
        self.channels
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .cloned()
    }

    pub fn channels_for_connector(&self, connector: &str) -> Vec<Arc<ConnectorChannel>> {
        let mut matched: Vec<Arc<ConnectorChannel>> = self
            .channels
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|ch| ch.settings_snapshot().connector == connector)
            .cloned()
            .collect();
        matched.sort_by(|a, b| a.name().cmp(b.name()));
        matched
    }

    pub fn channel_of(&self, connector: &str, name: &str) -> Option<Arc<ConnectorChannel>> {
        let found = self.channel_by_name(name)?;
        if found.settings_snapshot().connector == connector {
            Some(found)
        } else {
            None
        }
    }

    fn has_channel(&self, name: &str) -> bool {
        self.channels
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(name)
    }

    /// Registers or updates a channel in place (preserving its active hub receiver).
    pub async fn put_channel(
        self: &Arc<Self>,
        connector: &str,
        name: &str,
        settings: ChannelSettings,
    ) -> Result<(), ConnectorError> {
        let _guard = self.op_lock.lock().await;
        // Before this channel is stored, or it would pass for one that existed before the upgrade.
        self.ensure_assignments().await?;
        let storage_key = format!("{CHANNEL_PREFIX}{name}");
        if let Ok(Some(Value::Object(existing))) = self.ctx.storage.get(&storage_key).await {
            if existing.get("connector").and_then(Value::as_str) != Some(connector) {
                return Err(ConnectorError::new(409, "Kênh này thuộc connector khác."));
            }
        }

        self.install_channel(name, settings.clone()).await?;

        let mut record = match serde_json::to_value(&settings) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        };
        record.insert("seen_at".to_string(), Value::String(now_iso_seconds()));
        self.ctx
            .storage
            .put(&storage_key, &Value::Object(record))
            .await
            .map_err(|e| ConnectorError::new(500, format!("Không lưu được kênh: {e}")))?;

        self.seen_written
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.to_string(), Instant::now());
        Ok(())
    }

    pub async fn delete_channel(&self, connector: &str, name: &str) -> Result<(), ConnectorError> {
        let _guard = self.op_lock.lock().await;
        let storage_key = format!("{CHANNEL_PREFIX}{name}");
        if let Ok(Some(Value::Object(existing))) = self.ctx.storage.get(&storage_key).await {
            if existing.get("connector").and_then(Value::as_str) != Some(connector) {
                return Err(ConnectorError::new(409, "Kênh này thuộc connector khác."));
            }
        }

        self.drop_channel(name).await;
        let _ = self.ctx.storage.delete(&storage_key).await;
        Ok(())
    }

    /// Updates `seen_at` at most once every `SEEN_EVERY_S` seconds.
    pub async fn touch(&self, name: &str) {
        let now = Instant::now();
        let interval = StdDuration::from_secs_f64(SEEN_EVERY_S);
        {
            let seen = self.seen_written.read().unwrap_or_else(|e| e.into_inner());
            if let Some(&last) = seen.get(name) {
                if now.saturating_duration_since(last) < interval {
                    return;
                }
            }
        }

        let _guard = self.op_lock.lock().await;
        if !self.has_channel(name) {
            return;
        }
        let storage_key = format!("{CHANNEL_PREFIX}{name}");
        if let Ok(Some(Value::Object(mut row))) = self.ctx.storage.get(&storage_key).await {
            row.insert("seen_at".to_string(), Value::String(now_iso_seconds()));
            if self
                .ctx
                .storage
                .put(&storage_key, &Value::Object(row))
                .await
                .is_ok()
            {
                self.seen_written
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(name.to_string(), now);
            }
        }
    }

    /// Restores stored channels whose connectors are neither revoked nor disabled into `ctx.channels`.
    pub async fn restore_stored_channels(self: &Arc<Self>) {
        let _guard = self.op_lock.lock().await;
        // On failure the channels still come back; the `restore` job tries again.
        let _ = self.ensure_assignments().await;
        let rows = match self.channel_rows().await {
            Ok(r) => r,
            Err(err) => {
                warn!(error = %err, "connector channels could not be restored");
                return;
            }
        };

        for (name, row) in rows {
            let connector = row
                .get("connector")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if self.has_channel(&name)
                || !valid_channel_name(&name)
                || !owns_channel(connector, &name)
            {
                continue;
            }
            if self.key(connector).await.is_none() {
                continue;
            }
            let Some(settings) = settings_from_map(&row) else {
                continue;
            };
            if let Err(err) = self.install_channel(&name, settings).await {
                warn!(channel = %name, error = %err, "channel was not restored");
            }
        }
    }

    async fn install_channel(
        self: &Arc<Self>,
        name: &str,
        settings: ChannelSettings,
    ) -> Result<(), ConnectorError> {
        if let Some(existing) = self.channel_by_name(name) {
            existing.update_settings(settings);
            return Ok(());
        }

        let lookup: Arc<dyn ConnectorKeyLookup> = Arc::clone(self) as Arc<dyn ConnectorKeyLookup>;
        let channel = Arc::new(
            ConnectorChannel::new(name, settings, lookup)
                .map_err(|e| ConnectorError::new(500, format!("Không tạo được HTTP client cho kênh: {e}")))?,
        );

        self.ctx
            .channels
            .register_channel(PLUGIN_NAME, channel.clone())
            .await
            .map_err(|_| ConnectorError::new(409, "Tên kênh không dùng được."))?;

        self.channels
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.to_string(), channel);
        self.sync_owner_channels().await;
        Ok(())
    }

    async fn drop_channel(&self, name: &str) {
        let removed = self
            .channels
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
        self.seen_written
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
        if removed.is_some() {
            let _ = self
                .ctx
                .channels
                .unregister_channel(PLUGIN_NAME, name)
                .await;
            self.sync_owner_channels().await;
        }
    }

    pub(super) async fn channel_rows(&self) -> Result<Vec<(String, Map<String, Value>)>, ConnectorError> {
        let rows = self
            .ctx
            .storage
            .list(CHANNEL_PREFIX, MAX_STORAGE_LIST)
            .await
            .map_err(|e| ConnectorError::new(500, format!("Lỗi lưu trữ: {e}")))?;

        let mut out = Vec::with_capacity(rows.len());
        for (raw_key, value) in rows {
            if let Value::Object(map) = value {
                let name = raw_key
                    .strip_prefix(CHANNEL_PREFIX)
                    .unwrap_or(&raw_key)
                    .to_string();
                out.push((name, map));
            }
        }
        Ok(out)
    }
}

#[async_trait]
impl ConnectorKeyLookup for ConnectorsState {
    async fn key(&self, connector: &str) -> Option<String> {
        ConnectorsState::key(self, connector).await
    }

    fn may_reply(&self, channel: &str) -> Result<bool, NotReady> {
        match channel.strip_prefix(OPS_CHANNEL_PREFIX) {
            Some(base) => Ok(self.channel_mode(base)? != ChannelMode::Silent),
            None => Ok(self.channel_mode(channel)? == ChannelMode::Customers),
        }
    }
}

pub(super) fn is_truthy_str(v: Option<&Value>) -> bool {
    match v {
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Bool(b)) => *b,
        _ => false,
    }
}

pub(super) fn settings_from_map(row: &Map<String, Value>) -> Option<ChannelSettings> {
    let connector = row.get("connector")?.as_str()?.to_string();
    let callback_url = row.get("callback_url")?.as_str()?.to_string();
    let max_text_chars = row
        .get("max_text_chars")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    let markdown = row
        .get("markdown")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let rules = row
        .get("rules")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let disabled_tools = row
        .get("disabled_tools")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let require_role = row
        .get("require_role")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    Some(ChannelSettings {
        connector,
        callback_url,
        max_text_chars,
        markdown,
        rules,
        disabled_tools,
        require_role,
    })
}

/// `TurnSectionProvider` (`"channel_rules"`) injecting the registered channel's rules into the prompt.
pub struct ChannelRulesSection {
    state: Arc<ConnectorsState>,
}

impl ChannelRulesSection {
    pub fn new(state: Arc<ConnectorsState>) -> Self {
        Self { state }
    }
}

impl TurnSectionProvider for ChannelRulesSection {
    fn name(&self) -> &str {
        "channel_rules"
    }

    fn render(&self, _env: &PromptEnv, turn: &TurnInfo) -> Option<String> {
        let ch_name = turn.channel.as_deref()?;
        let channel = self.state.channel_by_name(ch_name)?;
        let rules = channel.settings_snapshot().rules;
        let trimmed = rules.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }
}

/// `PreToolHook` (`"zalo_channel_tools"`) of the `zalo_tools` plugin: keeps the extended Zalo
/// tools off external Zalo channels (`zalo`, `zalo-*`) and applies the Quick Connect policy to
/// Zalo tools on `qc-*` channels. Any other channel (`http`, `http-ops`, `cli`, ...) passes.
/// The generic per-channel `disabled_tools` switch is [`ChannelDisabledToolsHook`] (`connectors`).
pub struct ChannelToolsHook {
    state: Arc<ConnectorsState>,
}

impl ChannelToolsHook {
    pub fn new(state: Arc<ConnectorsState>) -> Self {
        Self { state }
    }
}

#[async_trait]
impl PreToolHook for ChannelToolsHook {
    fn name(&self) -> &str {
        "zalo_channel_tools"
    }

    async fn run(
        &self,
        _use_id: &str,
        tool_name: &str,
        args: &Value,
        _spec: &ToolSpecMeta,
        ctx: &HookContext,
    ) -> anyhow::Result<ToolDecision> {
        if let Some(ch_name) = ctx.channel.as_deref() {
            if (ch_name == "zalo" || ch_name.starts_with("zalo-"))
                && crate::connectors::zalo_actions_core::is_zalo_extended_tool(tool_name)
            {
                return Ok(ToolDecision::Deny {
                    reason: format!(
                        "the tool {tool_name} is internal-only and not permitted on external Zalo channel {ch_name}"
                    ),
                    hook: self.name().to_string(),
                });
            }
            if let Some(channel_id) = ch_name.strip_prefix(QC_CHANNEL_PREFIX) {
                let is_extended =
                    crate::connectors::zalo_actions_core::is_zalo_extended_tool(tool_name);
                if tool_name == "zalo_list_groups"
                    || tool_name == "zalo_get_group_messages"
                    || tool_name == "zalo_send_group_message"
                    || is_extended
                {
                    let Some(store) = self.state.quick_connect() else {
                        return Ok(ToolDecision::Deny {
                            reason: "Quick Connect chưa sẵn sàng — không thể dùng công cụ Zalo."
                                .to_string(),
                            hook: self.name().to_string(),
                        });
                    };
                    let policy = store.policy_for_channel(channel_id).await.ok().flatten();
                    let Some(policy) = policy else {
                        return Ok(ToolDecision::Deny {
                            reason: "Kênh Quick Connect không tồn tại hoặc không hợp lệ."
                                .to_string(),
                            hook: self.name().to_string(),
                        });
                    };
                    if !policy.can_use_zalo() {
                        return Ok(ToolDecision::Deny {
                            reason: "Kênh Quick Connect hiện không được phép dùng công cụ Zalo (đang tạm dừng, đã thu hồi, hết hạn hoặc chế độ chỉ chat)."
                                .to_string(),
                            hook: self.name().to_string(),
                        });
                    }
                    if tool_name == "zalo_get_group_messages" {
                        let thread_id = args
                            .get("thread_id")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or_default();
                        if !thread_id.is_empty() && !policy.is_group_allowed(thread_id) {
                            store
                                .record_event(
                                    "zalo_read_denied",
                                    Some(&policy.channel_id),
                                    None,
                                    Some(&policy.name),
                                    None,
                                    Some(&format!("hook denied group thread_id={thread_id}")),
                                )
                                .await;
                            return Ok(ToolDecision::Deny {
                                reason: format!(
                                    "Kênh Quick Connect không có quyền đọc tin nhắn nhóm Zalo '{thread_id}'."
                                ),
                                hook: self.name().to_string(),
                            });
                        }
                    } else if tool_name == "zalo_send_group_message" {
                        let thread_id = args
                            .get("thread_id")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or_default();
                        if !thread_id.is_empty() && !policy.is_group_allowed(thread_id) {
                            store
                                .record_event(
                                    "zalo_send_denied",
                                    Some(&policy.channel_id),
                                    None,
                                    Some(&policy.name),
                                    None,
                                    Some(&format!("hook denied group thread_id={thread_id}")),
                                )
                                .await;
                            return Ok(ToolDecision::Deny {
                                reason: format!(
                                    "Kênh Quick Connect không có quyền gửi tin vào nhóm Zalo '{thread_id}'."
                                ),
                                hook: self.name().to_string(),
                            });
                        }
                        let tag_all = args
                            .get("tag_all")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let text = args.get("text").and_then(Value::as_str).unwrap_or_default();
                        if !policy.allow_tag_all && (tag_all || text_triggers_tag_all(text)) {
                            store
                                .record_event(
                                    "zalo_send_denied",
                                    Some(&policy.channel_id),
                                    None,
                                    Some(&policy.name),
                                    None,
                                    Some(&format!("hook denied tag_all thread_id={thread_id}")),
                                )
                                .await;
                            return Ok(ToolDecision::Deny {
                                reason: "Kênh Quick Connect này không được phép dùng @All (tag_all)."
                                    .to_string(),
                                hook: self.name().to_string(),
                            });
                        }
                    } else if tool_name == "zalo_list_capabilities"
                        || tool_name == "zalo_recent_events"
                    {
                        return Ok(ToolDecision::Allow);
                    } else if tool_name == "zalo_reminders_polls_notes" {
                        let op = args
                            .get("op")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or_default();
                        let thread_id = args
                            .get("thread_id")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or_default();
                        let thread_type = args
                            .get("thread_type")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or_default()
                            .to_ascii_lowercase();
                        let is_group = args.get("is_group").and_then(Value::as_bool);
                        if op == "friend_board"
                            || is_group == Some(false)
                            || thread_type == "user"
                            || thread_id.is_empty()
                        {
                            return Ok(ToolDecision::Deny {
                                reason: "Kênh Quick Connect chỉ được phép thao tác nhắc hẹn/bình chọn/ghi chú trên nhóm Zalo cụ thể (không hỗ trợ chat cá nhân hoặc thiếu thread_id)."
                                    .to_string(),
                                hook: self.name().to_string(),
                            });
                        }
                        if !policy.is_group_allowed(thread_id) {
                            store
                                .record_event(
                                    "zalo_action_denied",
                                    Some(&policy.channel_id),
                                    None,
                                    Some(&policy.name),
                                    None,
                                    Some(&format!("hook denied group thread_id={thread_id}")),
                                )
                                .await;
                            return Ok(ToolDecision::Deny {
                                reason: format!(
                                    "Kênh Quick Connect không có quyền thao tác trên nhóm Zalo '{thread_id}'."
                                ),
                                hook: self.name().to_string(),
                            });
                        }
                    } else if is_extended
                        || matches!(
                            tool_name,
                            "zalo_call_api"
                                | "zalo_contacts_friends_labels"
                                | "zalo_rich_messaging"
                                | "zalo_group_admin"
                                | "zalo_business_profile"
                        )
                    {
                        return Ok(ToolDecision::Deny {
                            reason: "Kênh Quick Connect không được phép dùng công cụ quản trị Zalo này."
                                .to_string(),
                            hook: self.name().to_string(),
                        });
                    }
                }
            }
        }
        Ok(ToolDecision::Allow)
    }
}

/// `PreToolHook` (`"channel_tools"`) of the `connectors` plugin: denies any tool the active
/// connector channel switched off in its registration (`disabled_tools`). Channel-only, knows
/// no tool by name; the Zalo-specific guards live in [`ChannelToolsHook`] (plugin `zalo_tools`).
pub struct ChannelDisabledToolsHook {
    state: Arc<ConnectorsState>,
}

impl ChannelDisabledToolsHook {
    pub fn new(state: Arc<ConnectorsState>) -> Self {
        Self { state }
    }
}

#[async_trait]
impl PreToolHook for ChannelDisabledToolsHook {
    fn name(&self) -> &str {
        "channel_tools"
    }

    async fn run(
        &self,
        _use_id: &str,
        tool_name: &str,
        _args: &Value,
        _spec: &ToolSpecMeta,
        ctx: &HookContext,
    ) -> anyhow::Result<ToolDecision> {
        let Some(ch_name) = ctx.channel.as_deref() else {
            return Ok(ToolDecision::Allow);
        };
        // Quick Connect channels are governed by their own policy, as before the split.
        if ch_name.starts_with(QC_CHANNEL_PREFIX) {
            return Ok(ToolDecision::Allow);
        }
        if let Some(channel) = self.state.channel_by_name(ch_name) {
            let settings = channel.settings_snapshot();
            if settings.disabled_tools.iter().any(|t| t == tool_name) {
                return Ok(ToolDecision::Deny {
                    reason: format!(
                        "the tool {tool_name} is switched off for the channel {}",
                        channel.name()
                    ),
                    hook: self.name().to_string(),
                });
            }
        }
        Ok(ToolDecision::Allow)
    }
}

/// Background job `"restore"` that re-registers stored active connector channels on startup.
pub struct RestoreChannelsJob {
    state: Arc<ConnectorsState>,
}

impl RestoreChannelsJob {
    pub fn new(state: Arc<ConnectorsState>) -> Self {
        Self { state }
    }
}

#[async_trait]
impl PluginJobRunner for RestoreChannelsJob {
    async fn run(&self) {
        self.state.restore_stored_channels().await;
        while !self.state.assignments_ready() {
            tokio::time::sleep(ASSIGNMENTS_RETRY).await;
            self.state.retry_assignments().await;
        }
        // Park until cancelled on shutdown.
        std::future::pending::<()>().await;
    }
}
