//! The ten CRM rules as one pure function: patients + rules + existing tasks + `now` -> tasks.
//!
//! Ported 1:1 from `pema/clinic/crm_rules/engine.py`.

use std::collections::{HashMap, HashSet};

use chrono::{Duration, NaiveDate, TimeZone};

use crm_contracts::common::{to_vn, VnDatetime, VN_TZ};
use crm_contracts::crm::RuleKey;

use crate::crm_rules::dates::{add_days, days_between, next_birthday};
use crate::crm_rules::profile::{
    compute_profile, latest_session, refresh_patient, upcoming, DORMANT_AFTER_DAYS,
};
use crate::crm_rules::protocols::{protocol_for, ProtocolConfig};
use crate::crm_rules::records::{
    is_open_status, AppointmentSnapshot, AppointmentStatus, ExistingTask, PatientCrmUpdate,
    PatientSnapshot, ProfileView, Reconciliation, RulesOutcome, TaskCandidate,
};
use crate::crm_rules::rules::{RuleConfig, LASER_PROTOCOL_ID};

/// Every task is due at 09:00 +07:00 of its due day.
pub const DUE_HOUR: u32 = 9;

/// Default window for `d1`/`d3`/`d7` sessions (45 days).
pub const PROTOCOL_WINDOW_DAYS: i32 = 45;

/// A cancellation or no-show becomes a recall only when at least 24 real hours old.
pub const NO_SHOW_MIN_AGE_HOURS: i64 = 24;

/// A patient of 180+ days leaves the 90-day group (`dormant90` and `dormant180` are exclusive).
pub const LONG_DORMANT_AFTER_DAYS: i64 = 180;

/// Resolution text written when an open/rescheduled rule task is superseded.
pub const SUPERSEDED_RESOLUTION: &str = "Nguồn đã đổi: có lịch mới, mốc mới hoặc opt-out";

/// Clinic-local day (`+07:00`) of `now`.
pub fn clinic_today(now: VnDatetime) -> NaiveDate {
    to_vn(now).date_naive()
}

fn due_at(day: NaiveDate) -> VnDatetime {
    let naive = day
        .and_hms_opt(DUE_HOUR, 0, 0)
        .expect("09:00:00 is always a valid wall time");
    VN_TZ
        .from_local_datetime(&naive)
        .single()
        .expect("+07:00 is a fixed offset")
}

/// Idempotency key: `CRM:<rule>:<patient_code>:<source>`.
pub fn task_key(rule: RuleKey, patient_code: &str, source: &str) -> String {
    format!("CRM:{}:{}:{}", rule.as_str(), patient_code, source)
}

fn recall_reference(appointment: &AppointmentSnapshot) -> VnDatetime {
    appointment
        .cancelled_at
        .or(appointment.missed_at)
        .unwrap_or(appointment.starts_at)
}

fn recall_due_day(appointment: &AppointmentSnapshot) -> NaiveDate {
    let moment = appointment.cancelled_at.unwrap_or(appointment.starts_at);
    to_vn(moment).date_naive()
}

/// Latest cancelled/missed appointment that is at least 24 h old (on a tie, first listed).
fn recall_appointment(patient: &PatientSnapshot, now: VnDatetime) -> Option<&AppointmentSnapshot> {
    let min_age = Duration::hours(NO_SHOW_MIN_AGE_HOURS);
    let mut best: Option<&AppointmentSnapshot> = None;
    for a in &patient.appointments {
        if !matches!(
            a.status,
            AppointmentStatus::Missed | AppointmentStatus::Cancelled
        ) {
            continue;
        }
        if now.signed_duration_since(recall_reference(a)) < min_age {
            continue;
        }
        match best {
            None => best = Some(a),
            Some(current) if a.day() > current.day() => best = Some(a),
            _ => {}
        }
    }
    best
}

fn make_candidate(
    rule: &RuleConfig,
    patient: &PatientSnapshot,
    source: String,
    due: NaiveDate,
    now: VnDatetime,
    related_appointment_id: Option<String>,
    related_plan_id: Option<String>,
) -> Option<TaskCandidate> {
    if !rule.active {
        return None;
    }
    if rule.marketing && patient.marketing_opt_out {
        return None;
    }
    Some(TaskCandidate {
        task_key: task_key(rule.key, &patient.code, &source),
        patient_id: patient.id,
        patient_code: patient.code.clone(),
        rule_key: rule.key,
        reason: rule.name.clone(),
        priority: rule.priority,
        created_at: now,
        due_at: due_at(due),
        owner_user_id: if rule.key == RuleKey::D7 {
            patient.doctor_id
        } else {
            patient.cs_owner_id
        },
        suggested_action: rule.suggested_action.clone(),
        source_event_id: source,
        related_appointment_id,
        related_plan_id,
    })
}

fn candidates_for(
    patient: &PatientSnapshot,
    rules: &[RuleConfig],
    today: NaiveDate,
    now: VnDatetime,
    view: &ProfileView,
    protocols: Option<&HashMap<String, ProtocolConfig>>,
    out: &mut Vec<TaskCandidate>,
) {
    let future = upcoming(patient, today);
    let latest = latest_session(patient);

    for rule in rules {
        let candidate = match rule.key {
            RuleKey::D1 | RuleKey::D3 | RuleKey::D7 => {
                let protocol = rule.protocol.as_deref().unwrap_or(LASER_PROTOCOL_ID);
                let config = protocol_for(protocols, Some(protocol));
                let window = config
                    .as_ref()
                    .map(|c| c.window_days)
                    .unwrap_or(PROTOCOL_WINDOW_DAYS);
                let delay = config
                    .as_ref()
                    .map(|c| c.delay_for(rule.key, rule.delay_days))
                    .unwrap_or(rule.delay_days);
                let active_protocol = config.as_ref().is_none_or(|c| c.active);
                if let Some(session) = latest {
                    let age = days_between(session.day, today);
                    if session.protocol_id.as_deref() == Some(protocol)
                        && active_protocol
                        && (0..=i64::from(window)).contains(&age)
                    {
                        make_candidate(
                            rule,
                            patient,
                            session.id.clone(),
                            add_days(session.day, i64::from(delay)),
                            now,
                            None,
                            None,
                        )
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            RuleKey::Due => {
                let arrived_today = future.iter().any(|a| {
                    a.day() == today
                        && matches!(
                            a.status,
                            AppointmentStatus::Arrived | AppointmentStatus::InProgress
                        )
                });
                if view.expected_next_visit_at == Some(today) && !arrived_today {
                    make_candidate(
                        rule,
                        patient,
                        today.format("%Y-%m-%d").to_string(),
                        today,
                        now,
                        None,
                        None,
                    )
                } else {
                    None
                }
            }
            RuleKey::Overdue => {
                if view.overdue_days > 0 {
                    view.expected_next_visit_at.and_then(|expected| {
                        make_candidate(
                            rule,
                            patient,
                            expected.format("%Y-%m-%d").to_string(),
                            expected,
                            now,
                            None,
                            None,
                        )
                    })
                } else {
                    None
                }
            }
            RuleKey::NoShow => {
                if future.is_empty() {
                    recall_appointment(patient, now).and_then(|appt| {
                        make_candidate(
                            rule,
                            patient,
                            appt.id.clone(),
                            add_days(recall_due_day(appt), 1),
                            now,
                            Some(appt.id.clone()),
                            None,
                        )
                    })
                } else {
                    None
                }
            }
            RuleKey::Abandoned => {
                if view.remaining > 0
                    && view.age > i64::from(rule.delay_days)
                    && future.is_empty()
                {
                    patient.last_visit.and_then(|last_visit| {
                        let source = latest
                            .map(|s| s.id.clone())
                            .unwrap_or_else(|| last_visit.format("%Y-%m-%d").to_string());
                        make_candidate(
                            rule,
                            patient,
                            source,
                            add_days(last_visit, i64::from(rule.delay_days)),
                            now,
                            None,
                            patient.first_plan_id.clone(),
                        )
                    })
                } else {
                    None
                }
            }
            RuleKey::Dormant90 => {
                if (DORMANT_AFTER_DAYS..LONG_DORMANT_AFTER_DAYS).contains(&view.age)
                    && future.is_empty()
                {
                    patient.last_visit.and_then(|last_visit| {
                        make_candidate(
                            rule,
                            patient,
                            last_visit.format("%Y-%m-%d").to_string(),
                            add_days(last_visit, i64::from(rule.delay_days)),
                            now,
                            None,
                            None,
                        )
                    })
                } else {
                    None
                }
            }
            RuleKey::Dormant180 => {
                if view.age >= LONG_DORMANT_AFTER_DAYS && future.is_empty() {
                    patient.last_visit.and_then(|last_visit| {
                        make_candidate(
                            rule,
                            patient,
                            last_visit.format("%Y-%m-%d").to_string(),
                            add_days(last_visit, i64::from(rule.delay_days)),
                            now,
                            None,
                            None,
                        )
                    })
                } else {
                    None
                }
            }
            RuleKey::Birthday => patient.birth_date.and_then(|birth_date| {
                let birthday = next_birthday(birth_date, today);
                if days_between(today, birthday) <= i64::from(rule.delay_days) {
                    make_candidate(
                        rule,
                        patient,
                        birthday.format("%Y-%m-%d").to_string(),
                        birthday,
                        now,
                        None,
                        None,
                    )
                } else {
                    None
                }
            }),
            RuleKey::Manual => None,
        };

        if let Some(c) = candidate {
            out.push(c);
        }
    }
}

/// Build all candidate tasks for already-refreshed `patients`.
pub fn build_candidates(
    patients: &[PatientSnapshot],
    rules: &[RuleConfig],
    now: VnDatetime,
    protocols: Option<&HashMap<String, ProtocolConfig>>,
) -> Vec<TaskCandidate> {
    let today = clinic_today(now);
    let mut found = Vec::new();
    for patient in patients {
        let view = compute_profile(patient, today);
        candidates_for(patient, rules, today, now, &view, protocols, &mut found);
    }
    found
}

/// Idempotent merge of this run's candidates with stored tasks.
pub fn reconcile(candidates: &[TaskCandidate], existing: &[ExistingTask]) -> Reconciliation {
    let mut known: HashSet<String> = existing.iter().map(|t| t.task_key.clone()).collect();
    let eligible: HashSet<&str> = candidates.iter().map(|c| c.task_key.as_str()).collect();

    let mut new_tasks = Vec::new();
    for candidate in candidates {
        if known.insert(candidate.task_key.clone()) {
            new_tasks.push(candidate.clone());
        }
    }

    let superseded_keys = existing
        .iter()
        .filter(|t| {
            is_open_status(t.status)
                && t.rule_key != RuleKey::Manual
                && !eligible.contains(t.task_key.as_str())
        })
        .map(|t| t.task_key.clone())
        .collect();

    Reconciliation {
        new_tasks,
        superseded_keys,
    }
}

/// Pure rule engine entry point (`run()`): refresh patients -> build candidates -> reconcile.
pub fn run_rules(
    patients: &[PatientSnapshot],
    rules: &[RuleConfig],
    existing: &[ExistingTask],
    now: VnDatetime,
    protocols: Option<&HashMap<String, ProtocolConfig>>,
) -> RulesOutcome {
    let today = clinic_today(now);
    let mut refreshed = Vec::with_capacity(patients.len());
    let mut patient_updates: Vec<PatientCrmUpdate> = Vec::new();
    for patient in patients {
        let (fresh, update) = refresh_patient(patient, protocols);
        refreshed.push(fresh);
        if let Some(u) = update {
            patient_updates.push(u);
        }
    }

    let candidates = build_candidates(&refreshed, rules, now, protocols);
    let merged = reconcile(&candidates, existing);
    let profiles = refreshed
        .iter()
        .map(|p| (p.id, compute_profile(p, today)))
        .collect();

    RulesOutcome {
        today,
        candidates,
        new_tasks: merged.new_tasks,
        superseded_keys: merged.superseded_keys,
        patient_updates,
        refreshed,
        profiles,
    }
}
