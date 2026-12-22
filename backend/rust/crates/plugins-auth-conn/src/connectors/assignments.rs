//! Role assignments per connector channel (L4): which channel answers whom, chosen by the
//! administrator on the dashboard only.
//!
//! - [`Assignment`] is stored under `assign:<channel>`, apart from `channel:<channel>`, so it
//!   survives the channel being switched off, registered again or deleted.
//! - [`mode_of`] turns the assigned role into a [`ChannelMode`]; routes and adapters drop whatever
//!   the mode does not allow before it reaches the hub.
//! - Role names are never written here (H1): the [`RoleDirectory`] says which staff serves the
//!   base channel and which one serves its owner channel. Assigning never changes that choice.

use std::collections::HashMap;

use agent_proto::{valid_channel_name, ChannelPolicy, RoleBrief, RoleDirectory};
use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use thiserror::Error;
use tracing::warn;

use crate::connectors::owners::{ops_channel_name, OPS_CHANNEL_PREFIX};
use crate::connectors::plugin::{
    is_truthy_str, owns_channel, settings_from_map, ConnectorError, ConnectorsState,
    CHANNEL_PREFIX, CONNECTOR_PREFIX, MAX_STORAGE_LIST,
};

pub const ASSIGN_PREFIX: &str = "assign:";
/// Written once every channel stored before the upgrade has its assignment.
pub const ASSIGN_READY_KEY: &str = "assignments-ready";

const NOT_READY: &str = "Vai của các kênh chưa sẵn sàng, thử lại sau vài giây.";

/// What the administrator chose for one channel.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Assignment {
    /// Plugin name of the staff role; `None` = not assigned.
    pub role: Option<String>,
    /// `None` = nobody chose yet, waiting for `ChannelPolicy::seed_proactive`.
    pub proactive: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelMode {
    /// Answers everybody; listed owners reach the owner channel.
    Customers,
    /// Answers private messages of listed owners only.
    OwnersOnly,
    /// Answers nobody.
    Silent,
}

/// Starting up: the role directory or the stored assignments are not there yet.
#[derive(Debug, Clone, Copy, Error)]
#[error("the channel's role is not known yet")]
pub struct NotReady;

/// Mode of a channel that takes a role. `customers` / `owners`: the staff serving the base channel
/// and its owner channel right now.
pub fn mode_of(
    assigned: Option<&str>,
    customers: Option<&str>,
    owners: Option<&str>,
) -> ChannelMode {
    if customers.is_none() {
        // The profile has no staff at all: channels work as they did before roles.
        return ChannelMode::Customers;
    }
    if assigned.is_none() {
        ChannelMode::Silent
    } else if assigned == customers {
        ChannelMode::Customers
    } else if assigned == owners {
        ChannelMode::OwnersOnly
    } else {
        ChannelMode::Silent
    }
}

/// A role that can be assigned to the channel, and what it would do.
#[derive(Debug, Clone, Serialize)]
pub struct RoleOption {
    pub role: String,
    pub title: String,
    pub mode: ChannelMode,
}

/// Answer of `GET` / `PUT /assignments/:channel`.
#[derive(Debug, Clone, Serialize)]
pub struct AssignmentView {
    pub channel: String,
    /// The channel is registered with the agent right now.
    pub registered: bool,
    /// Always `None` for a channel that takes no role.
    pub role: Option<String>,
    pub proactive: bool,
    pub mode: ChannelMode,
    /// Why the stored role does not work, for the administrator.
    pub problem: Option<String>,
    /// Empty when the channel takes no role.
    pub options: Vec<RoleOption>,
    /// `None`: no staff writes first, there is nothing to switch.
    pub proactive_title: Option<String>,
    /// How many people may give orders on this channel.
    pub owners: usize,
}

/// RAM copy of the stored assignments.
#[derive(Debug, Default)]
pub(super) struct AssignmentStore {
    loaded: bool,
    /// `ASSIGN_READY_KEY` is stored: a channel without a record is a new, unassigned one.
    ready: bool,
    /// `None` = the stored record is unreadable: silent, and never overwritten by code.
    items: HashMap<String, Option<Assignment>>,
}

fn starting() -> ConnectorError {
    ConnectorError::new(503, NOT_READY)
}

fn role_options(directory: &dyn RoleDirectory, channel: &str) -> Vec<RoleOption> {
    let option = |brief: RoleBrief, mode| RoleOption {
        role: brief.role,
        title: brief.title,
        mode,
    };
    let mut options = Vec::new();
    if let Some(brief) = directory.role_for(channel, false) {
        options.push(option(brief, ChannelMode::Customers));
    }
    if let Some(brief) = directory.role_for(&ops_channel_name(channel), false) {
        // Without a staff of its own the owner channel falls back to the default one.
        if options.iter().all(|o| o.role != brief.role) {
            options.push(option(brief, ChannelMode::OwnersOnly));
        }
    }
    options
}

impl ConnectorsState {
    /// Loads the assignments into RAM (at plugin registration). On a storage error nothing is
    /// ready until `ensure_assignments` loads them again.
    pub async fn load_assignments(&self) {
        let storage = &self.ctx().storage;
        let read = async {
            let ready = storage.get(ASSIGN_READY_KEY).await?.is_some();
            let rows = storage.list(ASSIGN_PREFIX, MAX_STORAGE_LIST).await?;
            anyhow::Ok((ready, rows))
        };
        let (ready, rows) = match read.await {
            Ok(found) => found,
            Err(err) => {
                warn!(error = %err, "the channel roles could not be loaded");
                return;
            }
        };
        let items = rows
            .into_iter()
            .map(|(key, value)| {
                let channel = key.strip_prefix(ASSIGN_PREFIX).unwrap_or(&key).to_string();
                let assignment = serde_json::from_value::<Assignment>(value).ok();
                if assignment.is_none() {
                    warn!(channel = %channel, "the stored role of the channel is unreadable; it stays silent");
                }
                (channel, assignment)
            })
            .collect();
        *self.assignments.write().unwrap_or_else(|e| e.into_inner()) = AssignmentStore {
            loaded: true,
            ready,
            items,
        };
    }

    pub(super) fn assignments_ready(&self) -> bool {
        self.assignments
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .ready
    }

    /// Outer `None`: no record. Inner `None`: unreadable record.
    fn stored_assignment(&self, channel: &str) -> Option<Option<Assignment>> {
        self.assignments
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .items
            .get(channel)
            .cloned()
    }

    /// Storage first, RAM only once it is stored.
    async fn save_assignment(&self, channel: &str, assignment: Assignment) -> anyhow::Result<()> {
        self.ctx()
            .storage
            .put(&format!("{ASSIGN_PREFIX}{channel}"), &json!(assignment))
            .await?;
        self.assignments
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .items
            .insert(channel.to_string(), Some(assignment));
        Ok(())
    }

    /// One-time upgrade: every channel stored so far gets the staff that answers it today, then
    /// the ready mark is written. Callers hold `op_lock`; this never locks it.
    ///
    /// `Ok(false)`: the directory names no staff for a stored channel (profile without staff, or
    /// the staff table is not valid yet). Nothing is recorded for that channel and no mark is
    /// written, so a failed start can never leave an existing channel unassigned for good.
    pub(super) async fn ensure_assignments(&self) -> Result<bool, ConnectorError> {
        if self.assignments_ready() {
            return Ok(true);
        }
        let loaded = |state: &Self| {
            let store = state.assignments.read().unwrap_or_else(|e| e.into_inner());
            store.loaded
        };
        if !loaded(self) {
            self.load_assignments().await;
            if !loaded(self) {
                return Err(starting());
            }
            if self.assignments_ready() {
                return Ok(true);
            }
        }
        let directory = self.services().role_directory().ok_or_else(starting)?;

        let failed = |err: String| {
            warn!(error = %err, "the roles of the existing channels were not stored; will retry");
            starting()
        };
        for (channel, _) in self.channel_rows().await.map_err(|e| failed(e.message))? {
            if self.stored_assignment(&channel).is_some() {
                continue;
            }
            let Some(brief) = directory.role_for(&channel, false) else {
                return Ok(false);
            };
            let assignment = Assignment {
                role: Some(brief.role),
                proactive: None,
            };
            self.save_assignment(&channel, assignment)
                .await
                .map_err(|e| failed(e.to_string()))?;
        }
        let at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, false);
        self.ctx()
            .storage
            .put(ASSIGN_READY_KEY, &json!({ "at": at }))
            .await
            .map_err(|e| failed(e.to_string()))?;
        self.assignments
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .ready = true;
        Ok(true)
    }

    /// What the channel may answer right now.
    pub fn channel_mode(&self, channel: &str) -> Result<ChannelMode, NotReady> {
        let takes_role = self
            .channel_by_name(channel)
            .map_or(true, |live| live.settings_snapshot().require_role);
        self.mode_for(channel, takes_role)
    }

    fn mode_for(&self, channel: &str, takes_role: bool) -> Result<ChannelMode, NotReady> {
        if !takes_role {
            return Ok(ChannelMode::Customers);
        }
        let directory = self.services().role_directory().ok_or(NotReady)?;
        let customers = directory.role_for(channel, false).map(|b| b.role);
        let owners = directory
            .role_for(&ops_channel_name(channel), false)
            .map(|b| b.role);
        // Without any staff the ready mark is never written: only wait for it when there is one.
        if customers.is_some() && !self.assignments_ready() {
            return Err(NotReady);
        }
        let assigned = self.stored_assignment(channel).flatten().and_then(|a| a.role);
        Ok(mode_of(
            assigned.as_deref(),
            customers.as_deref(),
            owners.as_deref(),
        ))
    }

    /// 404 unless the name belongs to a connector that exists; the channel itself may not be
    /// registered yet, so a role can be chosen before the account is connected.
    async fn check_assignable(&self, channel: &str) -> Result<(), ConnectorError> {
        let missing = || ConnectorError::new(404, "Không có kênh này.");
        if !valid_channel_name(channel) || channel.starts_with(OPS_CHANNEL_PREFIX) {
            return Err(missing());
        }
        let connectors = self
            .ctx()
            .storage
            .list(CONNECTOR_PREFIX, MAX_STORAGE_LIST)
            .await
            .map_err(|e| ConnectorError::new(500, format!("Lỗi lưu trữ: {e}")))?;
        let owned = connectors.iter().any(|(key, row)| {
            !is_truthy_str(row.get("revoked_at"))
                && key
                    .strip_prefix(CONNECTOR_PREFIX)
                    .is_some_and(|connector| owns_channel(connector, channel))
        });
        if owned {
            Ok(())
        } else {
            Err(missing())
        }
    }

    /// Whether the channel takes a role: live registration, else the stored one, else yes.
    async fn takes_role(&self, channel: &str) -> Result<bool, ConnectorError> {
        if let Some(live) = self.channel_by_name(channel) {
            return Ok(live.settings_snapshot().require_role);
        }
        let row = self
            .ctx()
            .storage
            .get(&format!("{CHANNEL_PREFIX}{channel}"))
            .await
            .map_err(|e| ConnectorError::new(500, format!("Lỗi lưu trữ: {e}")))?;
        Ok(row
            .as_ref()
            .and_then(Value::as_object)
            .and_then(settings_from_map)
            .map_or(true, |settings| settings.require_role))
    }

    pub async fn assignment_view(&self, channel: &str) -> Result<AssignmentView, ConnectorError> {
        self.check_assignable(channel).await?;
        let takes_role = self.takes_role(channel).await?;
        self.view(channel, takes_role)
    }

    fn view(&self, channel: &str, takes_role: bool) -> Result<AssignmentView, ConnectorError> {
        let directory = self.services().role_directory().ok_or_else(starting)?;
        // Also for a channel that takes no role: its stored `proactive` is not known yet either.
        if !self.assignments_ready() && directory.role_for(channel, false).is_some() {
            return Err(starting());
        }
        let mode = self.mode_for(channel, takes_role).map_err(|_| starting())?;
        let options = if takes_role {
            role_options(directory.as_ref(), channel)
        } else {
            Vec::new()
        };
        let stored = self.stored_assignment(channel);
        let unreadable = matches!(stored, Some(None));
        let Assignment { role, proactive } = stored.flatten().unwrap_or_default();
        let role = role.filter(|_| takes_role);
        let problem = if mode != ChannelMode::Silent {
            None
        } else if unreadable {
            Some(
                "Không đọc được vai đã lưu nên kênh này đang im lặng. Chọn lại vai để sửa."
                    .to_string(),
            )
        } else {
            role.as_ref().map(|r| {
                format!(
                    "Vai '{r}' không còn bật nên kênh này đang im lặng. Bật lại vai đó hoặc chọn vai khác."
                )
            })
        };
        Ok(AssignmentView {
            channel: channel.to_string(),
            registered: self.channel_by_name(channel).is_some(),
            role,
            proactive: proactive.unwrap_or(false),
            mode,
            problem,
            options,
            proactive_title: directory.role_for(channel, true).map(|b| b.title),
            owners: self
                .ops_owners()
                .iter()
                .filter(|o| o.channel == channel)
                .count(),
        })
    }

    /// Stores the administrator's choice (dashboard only); it applies from the next message on.
    pub async fn set_assignment(
        &self,
        channel: &str,
        role: Option<String>,
        proactive: bool,
    ) -> Result<AssignmentView, ConnectorError> {
        let _guard = self.op_lock.lock().await;
        self.check_assignable(channel).await?;
        // Before the upgrade is done, a record written here would pass for an upgraded one.
        if !self.ensure_assignments().await? {
            return Err(starting());
        }
        let takes_role = self.takes_role(channel).await?;
        let role = if takes_role {
            if let Some(wanted) = &role {
                let directory = self.services().role_directory().ok_or_else(starting)?;
                let options = role_options(directory.as_ref(), channel);
                if options.iter().all(|o| &o.role != wanted) {
                    let titles: Vec<&str> = options.iter().map(|o| o.title.as_str()).collect();
                    return Err(ConnectorError::new(
                        422,
                        format!(
                            "Vai '{wanted}' không dùng được cho kênh này. Chọn: {}.",
                            titles.join(", ")
                        ),
                    ));
                }
            }
            role
        } else {
            if role.is_some() {
                return Err(ConnectorError::new(422, "Kênh này không dùng ô Vai."));
            }
            // Keep the upgraded role: an older connector may not have sent `require_role` yet.
            self.stored_assignment(channel).flatten().and_then(|a| a.role)
        };
        let assignment = Assignment {
            role,
            proactive: Some(proactive),
        };
        self.save_assignment(channel, assignment)
            .await
            .map_err(|e| ConnectorError::new(500, format!("Không lưu được vai: {e}")))?;
        self.view(channel, takes_role)
    }

    /// One more try at the upgrade, for the `restore` job.
    pub(super) async fn retry_assignments(&self) {
        let _guard = self.op_lock.lock().await;
        // The reason was logged where it failed.
        let _ = self.ensure_assignments().await;
    }
}

#[async_trait]
impl ChannelPolicy for ConnectorsState {
    fn proactive_on(&self, channel: &str) -> Option<bool> {
        if !self.assignments_ready() || self.channel_by_name(channel).is_none() {
            return None;
        }
        let Some(assignment) = self.stored_assignment(channel).flatten() else {
            return Some(false);
        };
        let on = assignment.proactive?;
        Some(on && self.channel_mode(channel).ok()? == ChannelMode::Customers)
    }

    async fn seed_proactive(&self, on: &[String]) -> anyhow::Result<bool> {
        let _guard = self.op_lock.lock().await;
        if !matches!(self.ensure_assignments().await, Ok(true)) {
            return Ok(false);
        }
        let waiting: Vec<(String, Assignment)> = {
            let store = self.assignments.read().unwrap_or_else(|e| e.into_inner());
            store
                .items
                .iter()
                .filter_map(|(channel, a)| Some((channel.clone(), a.clone()?)))
                .filter(|(_, a)| a.proactive.is_none())
                .collect()
        };
        for (channel, assignment) in waiting {
            let proactive = Some(on.contains(&channel));
            self.save_assignment(&channel, Assignment { proactive, ..assignment })
                .await?;
        }
        Ok(true)
    }
}
