//! The CRM read model of a patient and the protocol recommendation step.
//!
//! Ported 1:1 from `pema/clinic/crm_rules/profile.py`.

use std::collections::HashMap;

use chrono::NaiveDate;

use crm_contracts::crm::CrmProfile;

use crate::crm_rules::dates::{add_days, days_between};
use crate::crm_rules::protocols::{protocol_for, ProtocolConfig};
use crate::crm_rules::records::{
    AppointmentSnapshot, AppointmentStatus, LifecycleStage, PatientCrmUpdate, PatientSnapshot,
    ProfileView, RiskLevel, SessionSnapshot,
};

pub const APPOINTMENT_VISIT_REASON: &str = "Lịch hẹn đã xác nhận với phòng khám";
pub const SERVICE_PROTOCOL_SOURCE: &str = "service_protocol";
pub const APPOINTMENT_SOURCE: &str = "appointment";
pub const DORMANT_AFTER_DAYS: i64 = 90;
pub const RISK_OVERDUE_DAYS: i64 = 7;
pub const RISK_IDLE_DAYS: i64 = 45;

/// Active, not completed appointments on or after `today`, ordered soonest first.
pub fn upcoming(patient: &PatientSnapshot, today: NaiveDate) -> Vec<AppointmentSnapshot> {
    let mut rows: Vec<AppointmentSnapshot> = patient
        .appointments
        .iter()
        .filter(|a| a.active() && a.status != AppointmentStatus::Completed && a.day() >= today)
        .cloned()
        .collect();
    rows.sort_by_key(|a| a.starts_at);
    rows
}

/// Latest session by `day`; on a tie, the first one listed (matches Python stable reverse sort).
pub fn latest_session(patient: &PatientSnapshot) -> Option<&SessionSnapshot> {
    let mut best: Option<&SessionSnapshot> = None;
    for s in &patient.sessions {
        match best {
            None => best = Some(s),
            Some(current) if s.day > current.day => best = Some(s),
            _ => {}
        }
    }
    best
}

/// Compute the CRM read model (`profile(p)`) for `patient` on clinic-local day `today`.
pub fn compute_profile(patient: &PatientSnapshot, today: NaiveDate) -> ProfileView {
    let next_list = upcoming(patient, today);
    let next_appointment = next_list.first();
    let expected = next_appointment
        .map(AppointmentSnapshot::day)
        .or(patient.recommendation_at);
    let age = patient
        .last_visit
        .map(|d| days_between(d, today))
        .unwrap_or(0);
    let remaining = (patient.total_sessions - patient.completed_sessions).max(0);
    let overdue = expected
        .map(|d| days_between(d, today).max(0))
        .unwrap_or(0);

    let stage = if patient.reactivated_at.is_some() {
        LifecycleStage::Reactivated
    } else if patient.sessions.is_empty() {
        LifecycleStage::New
    } else if age >= DORMANT_AFTER_DAYS {
        LifecycleStage::Dormant
    } else if remaining > 0 {
        LifecycleStage::Treating
    } else {
        LifecycleStage::Returning
    };

    let at_risk = next_appointment.is_none()
        && (overdue > RISK_OVERDUE_DAYS || (remaining > 0 && age > RISK_IDLE_DAYS));

    ProfileView {
        last_visit_at: patient.last_visit,
        expected_next_visit_at: expected,
        expected_visit_source: if next_appointment.is_some() {
            Some(APPOINTMENT_SOURCE.to_string())
        } else {
            patient.expected_visit_source.clone()
        },
        expected_visit_reason: if next_appointment.is_some() {
            Some(APPOINTMENT_VISIT_REASON.to_string())
        } else {
            patient.expected_visit_reason.clone()
        },
        overdue_days: overdue,
        lifecycle_stage: stage,
        remaining,
        risk_level: if at_risk {
            RiskLevel::High
        } else {
            RiskLevel::Normal
        },
        age,
        marketing_opt_out: patient.marketing_opt_out,
    }
}

/// Convert [`ProfileView`] to the wire DTO [`CrmProfile`].
pub fn to_profile_dto(view: &ProfileView) -> CrmProfile {
    CrmProfile {
        lifecycle_stage: view.lifecycle_stage.as_str().to_string(),
        last_visit_at: view.last_visit_at,
        expected_next_visit_at: view.expected_next_visit_at,
        expected_visit_source: view.expected_visit_source.clone(),
        overdue_days: i32::try_from(view.overdue_days).unwrap_or(i32::MAX),
        remaining_sessions: view.remaining,
        risk_level: view.risk_level.as_str().to_string(),
        marketing_opt_out: view.marketing_opt_out,
    }
}

/// Compute the follow-up recommendation after a new session of an active protocol (`refresh()`).
///
/// Returns the updated [`PatientSnapshot`] and `Some(PatientCrmUpdate)` to persist, or `None` when
/// nothing changed.
pub fn refresh_patient(
    patient: &PatientSnapshot,
    protocols: Option<&HashMap<String, ProtocolConfig>>,
) -> (PatientSnapshot, Option<PatientCrmUpdate>) {
    let Some(latest) = latest_session(patient) else {
        return (patient.clone(), None);
    };
    let Some(config) = protocol_for(protocols, latest.protocol_id.as_deref()) else {
        return (patient.clone(), None);
    };
    if !config.active {
        return (patient.clone(), None);
    }
    let Some(followup_days) = config.followup_days else {
        return (patient.clone(), None);
    };
    if patient.last_protocol_session_id.as_deref() == Some(latest.id.as_str()) {
        return (patient.clone(), None);
    }

    let update = PatientCrmUpdate {
        patient_id: patient.id,
        recommendation_at: add_days(latest.day, i64::from(followup_days)),
        expected_visit_source: SERVICE_PROTOCOL_SOURCE.to_string(),
        expected_visit_reason: format!("Đánh giá D+{followup_days} sau {}", config.name),
        last_protocol_session_id: latest.id.clone(),
    };

    let mut refreshed = patient.clone();
    refreshed.recommendation_at = Some(update.recommendation_at);
    refreshed.expected_visit_source = Some(update.expected_visit_source.clone());
    refreshed.expected_visit_reason = Some(update.expected_visit_reason.clone());
    refreshed.last_protocol_session_id = Some(update.last_protocol_session_id.clone());

    (refreshed, Some(update))
}
