//! CRM profile (lifecycle stage, overdue days, risk) computed from visits, plans and appointments.
//!
//! 1:1 port of `pema/clinic/domain/profile.py`. Pure read-model computation with no database code.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

/// JS: `age >= 90` is `dormant`.
pub const DORMANT_AFTER_DAYS: i64 = 90;
pub const HIGH_RISK_OVERDUE_DAYS: i64 = 7;
pub const HIGH_RISK_ABANDON_DAYS: i64 = 45;

/// Patient lifecycle stage (`Literal["new", "returning", "treating", "dormant", "reactivated"]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleStage {
    New,
    Returning,
    Treating,
    Dormant,
    Reactivated,
}

impl LifecycleStage {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Returning => "returning",
            Self::Treating => "treating",
            Self::Dormant => "dormant",
            Self::Reactivated => "reactivated",
        }
    }
}

/// Patient retention risk level (`"normal"` | `"high"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    Normal,
    High,
}

impl RiskLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::High => "high",
        }
    }
}

/// Pure facts needed to compute a patient's CRM profile read model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileFacts {
    pub today: NaiveDate,
    /// Date of the newest completed session (JS `p.lastVisit`).
    pub last_visit: Option<NaiveDate>,
    pub has_sessions: bool,
    pub total_sessions: i64,
    pub completed_sessions: i64,
    /// Date of the next active, not completed appointment from today on (JS `upcoming(p)[0]`).
    pub next_appointment: Option<NaiveDate>,
    pub recommendation_at: Option<NaiveDate>,
    pub expected_visit_source: Option<String>,
    pub reactivated: bool,
    pub marketing_opt_out: bool,
}

/// Read model computed from visits, plans and appointments (mirrors `pema_contracts.crm.CrmProfile`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrmProfile {
    pub lifecycle_stage: LifecycleStage,
    pub last_visit_at: Option<NaiveDate>,
    pub expected_next_visit_at: Option<NaiveDate>,
    pub expected_visit_source: Option<String>,
    pub overdue_days: i64,
    pub remaining_sessions: i64,
    pub risk_level: RiskLevel,
    pub marketing_opt_out: bool,
}

/// JS `D.days(from, to)`: whole days from `start` to `end` (negative if `end` is earlier).
pub fn days_between(start: NaiveDate, end: NaiveDate) -> i64 {
    (end - start).num_days()
}

/// JS: `reactivated` > `new` (no session yet) > `dormant` (>= 90 days) > `treating`
/// (sessions left) > `returning`.
pub fn lifecycle_stage(facts: &ProfileFacts) -> LifecycleStage {
    let age = facts
        .last_visit
        .map(|last| days_between(last, facts.today))
        .unwrap_or(0);
    let remaining = (facts.total_sessions - facts.completed_sessions).max(0);
    if facts.reactivated {
        return LifecycleStage::Reactivated;
    }
    if !facts.has_sessions {
        return LifecycleStage::New;
    }
    if age >= DORMANT_AFTER_DAYS {
        return LifecycleStage::Dormant;
    }
    if remaining > 0 {
        return LifecycleStage::Treating;
    }
    LifecycleStage::Returning
}

/// Compute `CrmProfile` (lifecycle stage, expected next visit, overdue days, risk level).
pub fn compute_profile(facts: &ProfileFacts) -> CrmProfile {
    let expected = facts.next_appointment.or(facts.recommendation_at);
    let age = facts
        .last_visit
        .map(|last| days_between(last, facts.today))
        .unwrap_or(0);
    let remaining = (facts.total_sessions - facts.completed_sessions).max(0);
    let overdue = expected
        .map(|exp| days_between(exp, facts.today).max(0))
        .unwrap_or(0);
    let has_next = facts.next_appointment.is_some();
    let high = !has_next
        && (overdue > HIGH_RISK_OVERDUE_DAYS
            || (remaining > 0 && age > HIGH_RISK_ABANDON_DAYS));
    CrmProfile {
        lifecycle_stage: lifecycle_stage(facts),
        last_visit_at: facts.last_visit,
        expected_next_visit_at: expected,
        expected_visit_source: if has_next {
            Some("appointment".to_string())
        } else {
            facts.expected_visit_source.clone()
        },
        overdue_days: overdue,
        remaining_sessions: remaining,
        risk_level: if high {
            RiskLevel::High
        } else {
            RiskLevel::Normal
        },
        marketing_opt_out: facts.marketing_opt_out,
    }
}
