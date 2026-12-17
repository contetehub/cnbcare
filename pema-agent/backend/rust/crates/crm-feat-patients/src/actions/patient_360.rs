//! Patient 360 read model (`pema/clinic/actions/patient_360.py`).
//!
//! Original records remain the source of truth: every timeline row carries `source_id`.
//! Reading the 360 is itself audited (`patient.read_360`, ARCH-PB01).

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, TimeZone, Utc};
use crm_contracts::common::{to_vn, VN_TZ};
use crm_contracts::errors::DomainResult;
use crm_contracts::patients::{ConsentOut, Patient360, TimelineEvent};
use crm_contracts::{require, ActionContext, Permission};
use crm_db_core::{
    audit, load_patient_tx, map_db_err, names_of, require_patient_access, today_vn, ClinicDb,
    PatientRow,
};
use crm_domain::profile::{compute_profile, ProfileFacts};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::actions::patients::{patient_to_out, LIVE_PLAN_STATUSES, NOT_A_VISIT_STATUSES};
use crate::mappers::{
    activity_out, appointment_out, consent_out, crm_profile_out, episode_out, plan_money_visible,
    plan_out, session_out, task_out, AppointmentRow, ConsentRow, CrmActivityRow, CrmTaskRow,
    EpisodeRow, TreatmentPlanRow, TreatmentSessionRow,
};

pub const RECENT_SESSIONS: i64 = 10;
pub const RECENT_ACTIVITIES: i64 = 10;
pub const RECENT_APP_EVENTS: i64 = 10;
pub const RECENT_CONSULT_NOTES: i64 = 10;
pub const APPOINTMENT_WINDOW: i64 = 20;
pub const TIMELINE_LIMIT: usize = 60;
pub const OPEN_TASK_STATUSES: &[&str] = &["open", "rescheduled"];

struct ConsultNoteTimelineRow {
    id: Uuid,
    approved_by: Option<Uuid>,
    approved_at: Option<DateTime<Utc>>,
}

impl<'r> FromRow<'r, PgRow> for ConsultNoteTimelineRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            approved_by: row.try_get("approved_by")?,
            approved_at: row.try_get("approved_at")?,
        })
    }
}

struct PatientAppEventTimelineRow {
    id: Uuid,
    kind: String,
    created_by: Option<Uuid>,
    created_at: DateTime<Utc>,
}

impl<'r> FromRow<'r, PgRow> for PatientAppEventTimelineRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            kind: row.try_get("kind")?,
            created_by: row.try_get("created_by")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

struct PatientClinicalNoteTimelineRow {
    id: Uuid,
    reviewed_by: Option<Uuid>,
    reviewed_at: DateTime<Utc>,
}

impl<'r> FromRow<'r, PgRow> for PatientClinicalNoteTimelineRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            reviewed_by: row.try_get("reviewed_by")?,
            reviewed_at: row.try_get("reviewed_at")?,
        })
    }
}

fn appointment_label(status: &str) -> &str {
    match status {
        "booked" => "Đặt hẹn",
        "confirmed" => "Đã xác nhận",
        "arrived" => "Đã đến",
        "in_progress" => "Đang khám",
        "completed" => "Hoàn tất",
        "cancelled" => "Đã hủy",
        "missed" => "Vắng hẹn",
        other => other,
    }
}

fn app_event_title(kind: &str) -> &'static str {
    match kind {
        "aftercare" => "Đã gửi hướng dẫn chăm sóc",
        _ => "Cập nhật gửi vào app",
    }
}

fn channel_label(channel: &str) -> &str {
    match channel {
        "call" => "Gọi điện",
        "zalo" => "Zalo",
        "sms" => "SMS",
        "internal_note" => "Ghi chú nội bộ",
        other => other,
    }
}

fn outcome_label(outcome: Option<&str>) -> &'static str {
    match outcome.unwrap_or("") {
        "unanswered" => "Không nghe máy",
        "callback" => "Gọi lại sau",
        "no_need" => "Đã liên hệ, chưa có nhu cầu",
        "busy" => "Đang bận, hẹn gọi lại",
        "booked" => "Đồng ý đặt lịch",
        "doctor" => "Muốn bác sĩ tư vấn",
        "reaction" => "Có phản hồi sau điều trị",
        "complaint" => "Khiếu nại",
        "optout" => "Không muốn nhận CSKH",
        "invalid" => "Sai số / không liên hệ được",
        _ => "Ghi chú",
    }
}

async fn load_profile_facts(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
    patient: &PatientRow,
    plans: &[TreatmentPlanRow],
) -> DomainResult<ProfileFacts> {
    let today = today_vn();
    let start_vn = VN_TZ
        .from_local_datetime(&today.and_hms_opt(0, 0, 0).expect("valid midnight"))
        .single()
        .expect("fixed +07:00 offset is unambiguous");
    let start_utc = start_vn.with_timezone(&Utc);

    let last_session_at: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"
        SELECT performed_at
        FROM clinic.treatment_session
        WHERE clinic_id = $1
          AND patient_id = $2
          AND status = 'completed'
        ORDER BY performed_at DESC
        LIMIT 1
        "#,
    )
    .bind(clinic_id)
    .bind(patient.id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let any_session: Option<Uuid> = sqlx::query_scalar(
        r#"
        SELECT id
        FROM clinic.treatment_session
        WHERE clinic_id = $1
          AND patient_id = $2
        LIMIT 1
        "#,
    )
    .bind(clinic_id)
    .bind(patient.id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let next_appointment: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"
        SELECT starts_at
        FROM clinic.appointment
        WHERE clinic_id = $1
          AND patient_id = $2
          AND NOT (status = ANY($3))
          AND starts_at >= $4
        ORDER BY starts_at ASC
        LIMIT 1
        "#,
    )
    .bind(clinic_id)
    .bind(patient.id)
    .bind(NOT_A_VISIT_STATUSES)
    .bind(start_utc)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let mut total_sessions: i64 = 0;
    let mut completed_sessions: i64 = 0;
    for plan in plans {
        if LIVE_PLAN_STATUSES.contains(&plan.status.as_str()) {
            total_sessions += i64::from(plan.total_sessions);
            completed_sessions += i64::from(plan.completed_sessions);
        }
    }

    Ok(ProfileFacts {
        today,
        last_visit: last_session_at.map(|dt| to_vn(dt).date_naive()),
        has_sessions: any_session.is_some(),
        total_sessions,
        completed_sessions,
        next_appointment: next_appointment.map(|dt| to_vn(dt).date_naive()),
        recommendation_at: patient.recommendation_at,
        expected_visit_source: patient.expected_visit_source.clone(),
        reactivated: patient.reactivated_at.is_some(),
        marketing_opt_out: patient.marketing_opt_out,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_timeline(
    sessions: &[TreatmentSessionRow],
    appointments: &[AppointmentRow],
    activities: &[CrmActivityRow],
    consents: &[ConsentRow],
    notes: &[ConsultNoteTimelineRow],
    names: &HashMap<Uuid, String>,
    app_events: &[PatientAppEventTimelineRow],
    clinical_note: Option<&PatientClinicalNoteTimelineRow>,
) -> Vec<TimelineEvent> {
    let mut rows: Vec<TimelineEvent> = Vec::new();

    for s in sessions {
        rows.push(TimelineEvent {
            id: format!("session:{}", s.id),
            at: to_vn(s.performed_at),
            kind: "session".to_string(),
            title: s.title.clone(),
            detail: None,
            by: s.doctor_id.and_then(|id| names.get(&id).cloned()),
            source_id: Some(s.id.to_string()),
        });
    }

    for a in appointments {
        rows.push(TimelineEvent {
            id: format!("appointment:{}", a.id),
            at: to_vn(a.starts_at),
            kind: "appointment".to_string(),
            title: format!("Lịch hẹn · {}", appointment_label(&a.status)),
            detail: None,
            by: a.created_by.and_then(|id| names.get(&id).cloned()),
            source_id: Some(a.id.to_string()),
        });
    }

    for c in activities {
        let outcome = outcome_label(c.outcome.as_deref());
        rows.push(TimelineEvent {
            id: format!("crm_activity:{}", c.id),
            at: to_vn(c.occurred_at),
            kind: "crm_activity".to_string(),
            title: format!("{} · {}", channel_label(&c.channel), outcome),
            detail: None,
            by: c.actor_user_id.and_then(|id| names.get(&id).cloned()),
            source_id: Some(c.id.to_string()),
        });
    }

    for k in consents {
        let state_label = if k.granted { "có" } else { "rút" };
        rows.push(TimelineEvent {
            id: format!("consent:{}", k.id),
            at: to_vn(k.created_at),
            kind: "consent".to_string(),
            title: format!("Đồng ý {} · {}", k.kind, state_label),
            detail: None,
            by: None,
            source_id: Some(k.id.to_string()),
        });
    }

    for n in notes {
        let Some(approved_at) = n.approved_at else {
            continue;
        };
        rows.push(TimelineEvent {
            id: format!("consult:{}", n.id),
            at: to_vn(approved_at),
            kind: "consult".to_string(),
            title: "Ghi chú tư vấn đã được duyệt".to_string(),
            detail: None,
            by: n.approved_by.and_then(|id| names.get(&id).cloned()),
            source_id: Some(n.id.to_string()),
        });
    }

    for ev in app_events {
        rows.push(TimelineEvent {
            id: format!("app_event:{}", ev.id),
            at: to_vn(ev.created_at),
            kind: "app_event".to_string(),
            title: app_event_title(&ev.kind).to_string(),
            detail: None,
            by: ev.created_by.and_then(|id| names.get(&id).cloned()),
            source_id: Some(ev.id.to_string()),
        });
    }

    if let Some(cn) = clinical_note {
        rows.push(TimelineEvent {
            id: format!("clinical_note:{}", cn.id),
            at: to_vn(cn.reviewed_at),
            kind: "consult".to_string(),
            title: "Bác sĩ ghi nhận khám và chẩn đoán".to_string(),
            detail: None,
            by: cn.reviewed_by.and_then(|id| names.get(&id).cloned()),
            source_id: Some(cn.id.to_string()),
        });
    }

    rows.sort_by(|a, b| b.at.cmp(&a.at));
    rows.truncate(TIMELINE_LIMIT);
    rows
}

/// Build and audit the Patient 360 read model (`Permission::PatientRead360`, doctor-scoped).
pub async fn get_patient_360(
    db: &ClinicDb,
    ctx: &ActionContext,
    patient_id: Uuid,
) -> DomainResult<Patient360> {
    require(ctx, Permission::PatientRead360)?;
    let cid = ctx.clinic_id;

    let mut tx = db.begin().await?;
    let patient = load_patient_tx(&mut *tx, cid, patient_id).await?;
    require_patient_access(&mut *tx, ctx, patient_id).await?;
    let patient_dto = patient_to_out(&mut *tx, cid, &patient).await?;

    let episodes: Vec<EpisodeRow> = sqlx::query_as(
        r#"
        SELECT id, title, status, started_on, closed_on
        FROM clinic.episode
        WHERE clinic_id = $1
          AND patient_id = $2
        ORDER BY started_on DESC
        "#,
    )
    .bind(cid)
    .bind(patient_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let plans: Vec<TreatmentPlanRow> = sqlx::query_as(
        r#"
        SELECT
            id, episode_id, service_code, title, total_sessions, completed_sessions,
            status, goal, doctor_id, version, unit_price_vnd, discount_vnd,
            agreed_price_vnd, service_terms_version
        FROM clinic.treatment_plan
        WHERE clinic_id = $1
          AND patient_id = $2
        ORDER BY id
        "#,
    )
    .bind(cid)
    .bind(patient_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let sessions: Vec<TreatmentSessionRow> = sqlx::query_as(
        r#"
        SELECT
            id, plan_id, performed_at, doctor_id, protocol_id, title, status,
            session_type, region, view, next_visit_on, reviewed, version
        FROM clinic.treatment_session
        WHERE clinic_id = $1
          AND patient_id = $2
        ORDER BY performed_at DESC
        LIMIT $3
        "#,
    )
    .bind(cid)
    .bind(patient_id)
    .bind(RECENT_SESSIONS)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let appointments: Vec<AppointmentRow> = sqlx::query_as(
        r#"
        SELECT
            id, patient_id, doctor_id, room_id, starts_at, duration_min, status,
            note, cancel_reason, cancelled_at, missed_at, created_by, version
        FROM clinic.appointment
        WHERE clinic_id = $1
          AND patient_id = $2
        ORDER BY starts_at DESC
        LIMIT $3
        "#,
    )
    .bind(cid)
    .bind(patient_id)
    .bind(APPOINTMENT_WINDOW)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let task_rows: Vec<CrmTaskRow> = sqlx::query_as(
        r#"
        SELECT
            t.id, t.patient_id, t.rule_key, t.task_key, t.reason, t.priority, t.status,
            t.owner_user_id, t.due_at, t.created_at, t.suggested_action, t.source_event_id,
            t.related_appointment_id, t.resolution, t.resolved_at, t.version,
            u.display_name AS owner_name
        FROM clinic.crm_task t
        LEFT JOIN clinic.user_account u
          ON u.id = t.owner_user_id AND u.clinic_id = t.clinic_id
        WHERE t.clinic_id = $1
          AND t.patient_id = $2
          AND t.status = ANY($3)
        ORDER BY t.due_at
        "#,
    )
    .bind(cid)
    .bind(patient_id)
    .bind(OPEN_TASK_STATUSES)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let activity_rows: Vec<CrmActivityRow> = sqlx::query_as(
        r#"
        SELECT
            a.id, a.patient_id, a.task_id, a.kind, a.channel, a.outcome, a.note,
            a.actor_user_id, a.occurred_at, a.next_action_at, a.related_appointment_id,
            u.display_name AS actor_name
        FROM clinic.crm_activity a
        LEFT JOIN clinic.user_account u
          ON u.id = a.actor_user_id AND u.clinic_id = a.clinic_id
        WHERE a.clinic_id = $1
          AND a.patient_id = $2
        ORDER BY a.occurred_at DESC
        LIMIT $3
        "#,
    )
    .bind(cid)
    .bind(patient_id)
    .bind(RECENT_ACTIVITIES)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let consent_history: Vec<ConsentRow> = sqlx::query_as(
        r#"
        SELECT id, kind, granted, granted_at, revoked_at, source, created_at
        FROM clinic.consent
        WHERE clinic_id = $1
          AND patient_id = $2
        ORDER BY created_at DESC, id DESC
        "#,
    )
    .bind(cid)
    .bind(patient_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let mut seen_kinds: HashSet<&str> = HashSet::new();
    let mut consents: Vec<ConsentOut> = Vec::new();
    for c in &consent_history {
        if seen_kinds.insert(c.kind.as_str()) {
            consents.push(consent_out(c)?);
        }
    }

    let notes: Vec<ConsultNoteTimelineRow> = sqlx::query_as(
        r#"
        SELECT id, approved_by, approved_at
        FROM clinic.consult_note
        WHERE clinic_id = $1
          AND patient_id = $2
          AND status = 'approved'
        ORDER BY approved_at DESC
        LIMIT $3
        "#,
    )
    .bind(cid)
    .bind(patient_id)
    .bind(RECENT_CONSULT_NOTES)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let app_events: Vec<PatientAppEventTimelineRow> = sqlx::query_as(
        r#"
        SELECT id, kind, created_by, created_at
        FROM clinic.patient_app_event
        WHERE clinic_id = $1
          AND patient_id = $2
        ORDER BY created_at DESC
        LIMIT $3
        "#,
    )
    .bind(cid)
    .bind(patient_id)
    .bind(RECENT_APP_EVENTS)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let clinical_note: Option<PatientClinicalNoteTimelineRow> = sqlx::query_as(
        r#"
        SELECT id, reviewed_by, reviewed_at
        FROM clinic.patient_clinical_note
        WHERE clinic_id = $1
          AND patient_id = $2
        LIMIT 1
        "#,
    )
    .bind(cid)
    .bind(patient_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let mut user_ids: Vec<Uuid> = Vec::new();
    for s in &sessions {
        if let Some(id) = s.doctor_id {
            user_ids.push(id);
        }
    }
    for ev in &app_events {
        if let Some(id) = ev.created_by {
            user_ids.push(id);
        }
    }
    if let Some(ref cn) = clinical_note {
        if let Some(id) = cn.reviewed_by {
            user_ids.push(id);
        }
    }
    for n in &notes {
        if let Some(id) = n.approved_by {
            user_ids.push(id);
        }
    }
    for a in &appointments {
        if let Some(id) = a.created_by {
            user_ids.push(id);
        }
    }
    for a in &activity_rows {
        if let Some(id) = a.actor_user_id {
            user_ids.push(id);
        }
    }
    let names = names_of(&mut *tx, cid, user_ids).await?;

    let facts = load_profile_facts(&mut tx, cid, &patient, &plans).await?;
    let profile = crm_profile_out(compute_profile(&facts));
    let timeline = build_timeline(
        &sessions,
        &appointments,
        &activity_rows,
        &consent_history,
        &notes,
        &names,
        &app_events,
        clinical_note.as_ref(),
    );

    let show_money = plan_money_visible(ctx);
    let mut appt_dtos = Vec::with_capacity(appointments.len());
    for a in &appointments {
        appt_dtos.push(appointment_out(a, &patient.code)?);
    }
    let mut task_dtos = Vec::with_capacity(task_rows.len());
    for t in &task_rows {
        task_dtos.push(task_out(t, &patient.code)?);
    }
    let mut activity_dtos = Vec::with_capacity(activity_rows.len());
    for a in &activity_rows {
        activity_dtos.push(activity_out(a)?);
    }

    let dto = Patient360 {
        patient: patient_dto,
        profile,
        episodes: episodes.iter().map(episode_out).collect(),
        plans: plans.iter().map(|p| plan_out(p, show_money)).collect(),
        recent_sessions: sessions.iter().map(session_out).collect(),
        appointments: appt_dtos,
        open_tasks: task_dtos,
        recent_activities: activity_dtos,
        consents,
        timeline,
        alerts: patient.alerts.clone(),
    };

    let pid_str = patient_id.to_string();
    audit::record(
        &mut tx,
        ctx,
        "patient.read_360",
        "patient",
        Some(&pid_str),
        None,
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    Ok(dto)
}
