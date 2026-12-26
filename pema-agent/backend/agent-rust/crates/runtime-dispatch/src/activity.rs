//! Dashboard activity read/delete service.
//!
//! Wraps `runtime_store::ActivityStore` when PostgreSQL is configured, and returns empty
//! pages/reports cleanly when running without a database, plus recent-activity snapshots
//! combining persisted sessions/turns with active in-flight turns from `LiveTurnTracker`.

use runtime_store::{
    clamp_page, like_pattern, ActivityStore, AdminMessageRow, AdminPage, AdminSessionDetail,
    AdminSessionSummary, AdminTraceEventRow, AdminTurnDetail, AdminTurnSummary, AdminUsageDay,
    AdminUsageReport,
};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::live::{ActiveTurnInfo, LiveTurnTracker};

use runtime_store::storage::AdminUsageTotals;
pub use runtime_store::storage::{MAX_DAYS, MAX_PAGE, PAGE_SIZE, SEARCH_CHARS};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentActivity {
    pub active_turns: Vec<ActiveTurnInfo>,
    pub sessions: AdminPage<AdminSessionSummary>,
    pub turns: AdminPage<AdminTurnSummary>,
}

/// Sessions, turns, usage, and live activity view for one agent and one tenant.
#[derive(Clone)]
pub struct Activity {
    store: Option<ActivityStore>,
    tracker: Option<LiveTurnTracker>,
}

impl Activity {
    pub fn new(
        pool: Option<PgPool>,
        tenant_id: impl Into<String>,
        agent: impl Into<String>,
        timezone: impl Into<String>,
    ) -> Self {
        let store = pool.map(|p| ActivityStore::new(p, tenant_id, agent, timezone));
        Self {
            store,
            tracker: None,
        }
    }

    pub fn from_store(store: ActivityStore) -> Self {
        Self {
            store: Some(store),
            tracker: None,
        }
    }

    pub fn empty() -> Self {
        Self {
            store: None,
            tracker: None,
        }
    }

    pub fn with_tracker(mut self, tracker: LiveTurnTracker) -> Self {
        self.tracker = Some(tracker);
        self
    }

    pub fn active_turns(&self) -> Vec<ActiveTurnInfo> {
        self.tracker
            .as_ref()
            .map(LiveTurnTracker::list)
            .unwrap_or_default()
    }

    pub async fn sessions(
        &self,
        channel: Option<&str>,
        search: &str,
        page: i64,
    ) -> anyhow::Result<AdminPage<AdminSessionSummary>> {
        let Some(ref store) = self.store else {
            return Ok(AdminPage {
                items: Vec::new(),
                has_more: false,
            });
        };
        store.sessions(channel, search, clamp_page(page)).await
    }

    pub async fn session(&self, session_id: &str) -> anyhow::Result<Option<AdminSessionDetail>> {
        let Some(ref store) = self.store else {
            return Ok(None);
        };
        store.session(session_id).await
    }

    pub async fn delete_session(&self, session_id: &str) -> anyhow::Result<bool> {
        let Some(ref store) = self.store else {
            return Ok(false);
        };
        store.delete_session(session_id).await
    }

    pub async fn delete_sessions(&self, session_ids: &[String]) -> anyhow::Result<u64> {
        let Some(ref store) = self.store else {
            return Ok(0);
        };
        store.delete_sessions(session_ids).await
    }

    pub async fn turns(
        &self,
        channel: Option<&str>,
        session_id: Option<&str>,
        errors_only: bool,
        page: i64,
    ) -> anyhow::Result<AdminPage<AdminTurnSummary>> {
        let Some(ref store) = self.store else {
            return Ok(AdminPage {
                items: Vec::new(),
                has_more: false,
            });
        };
        store
            .turns(channel, session_id, errors_only, clamp_page(page))
            .await
    }

    pub async fn turn(&self, turn_id: &str) -> anyhow::Result<Option<AdminTurnDetail>> {
        let Some(ref store) = self.store else {
            return Ok(None);
        };
        store.turn(turn_id).await
    }

    pub async fn usage(&self, days: i32) -> anyhow::Result<AdminUsageReport> {
        let Some(ref store) = self.store else {
            return Ok(AdminUsageReport {
                today: None,
                days: Vec::new(),
                all_time: AdminUsageTotals {
                    turns: 0,
                    failed: 0,
                    input_tokens: 0,
                    output_tokens: 0,
                },
            });
        };
        store.usage(days.clamp(1, MAX_DAYS)).await
    }

    /// Returns a snapshot of currently running turns plus the newest page of sessions and turns.
    pub async fn recent(&self, channel: Option<&str>) -> anyhow::Result<RecentActivity> {
        let sessions = self.sessions(channel, "", 0).await?;
        let turns = self.turns(channel, None, false, 0).await?;
        Ok(RecentActivity {
            active_turns: self.active_turns(),
            sessions,
            turns,
        })
    }
}

pub fn normalize_search(search: &str) -> Option<String> {
    like_pattern(search)
}

pub use runtime_store::{
    ActivityStore as PgActivityStore, AdminMessageRow as ActivityMessageRow,
    AdminPage as ActivityPage, AdminSessionDetail as ActivitySessionDetail,
    AdminSessionSummary as ActivitySessionSummary, AdminTraceEventRow as ActivityTraceEventRow,
    AdminTurnDetail as ActivityTurnDetail, AdminTurnSummary as ActivityTurnSummary,
    AdminUsageDay as ActivityUsageDay, AdminUsageReport as ActivityUsageReport,
};
pub type Page<T> = AdminPage<T>;
pub type SessionSummary = AdminSessionSummary;
pub type SessionDetail = AdminSessionDetail;
pub type MessageRow = AdminMessageRow;
pub type TurnSummary = AdminTurnSummary;
pub type TurnDetail = AdminTurnDetail;
pub type TraceEventRow = AdminTraceEventRow;
pub type UsageDay = AdminUsageDay;
pub type UsageReport = AdminUsageReport;
