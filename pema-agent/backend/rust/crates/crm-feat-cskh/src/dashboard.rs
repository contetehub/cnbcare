//! Clinic and doctor-home KPI aggregations (`GET /api/v1/dashboard/kpis`).
//!
//! 1:1 Rust port of `pema/clinic/actions/dashboard.py`.

use std::collections::HashMap;

use chrono::{DateTime, Datelike, Duration, NaiveDate, TimeZone, Utc};
use crm_contracts::appointments::AppointmentStatus;
use crm_contracts::common::VN_TZ;
use crm_contracts::crm::{CrmChannel, CrmOutcome, TaskStatus};
use crm_contracts::dashboard::{
    AppointmentKpis, CareKpis, DashboardKpisOut, DashboardRange, DashboardScope, PatientKpis,
};
use crm_contracts::errors::DomainResult;
use crm_contracts::{has_permission, is_doctor_scoped, require_any, ActionContext, Permission};
use crm_db_core::{map_db_err, today_vn, ClinicDb};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, Postgres, QueryBuilder, Row, Transaction};

use crate::crm_tasks::{push_doctor_task_condition, push_patient_scope_subquery, OPEN_STATUSES};

const VISIT_STATUSES: [&str; 3] = [
    AppointmentStatus::Arrived.as_str(),
    AppointmentStatus::InProgress.as_str(),
    AppointmentStatus::Completed.as_str(),
];

const NOT_REACHED_OUTCOMES: [&str; 2] = [
    CrmOutcome::Unanswered.as_str(),
    CrmOutcome::Invalid.as_str(),
];

const DUE_STATUSES: [&str; 3] = [
    OPEN_STATUSES[0],
    OPEN_STATUSES[1],
    TaskStatus::Resolved.as_str(),
];

/// First and last calendar day (inclusive, clinic time). Weeks run Monday through Sunday.
pub fn range_days(range: DashboardRange, today: NaiveDate) -> (NaiveDate, NaiveDate) {
    match range {
        DashboardRange::Today => (today, today),
        DashboardRange::Week => {
            let offset = i64::from(today.weekday().num_days_from_monday());
            let monday = today - Duration::days(offset);
            (monday, monday + Duration::days(6))
        }
        DashboardRange::Month => {
            let first = today.with_day(1).expect("day 1 is valid for any month");
            let following = (first + Duration::days(32))
                .with_day(1)
                .expect("day 1 of following month is valid");
            (first, following - Duration::days(1))
        }
    }
}

/// Whole percent rounded half-up (matching JS `Math.round` / Python `(part * 200 + whole) // (2 * whole)`),
/// or `None` when `whole <= 0`.
pub fn percent(part: i64, whole: i64) -> Option<i32> {
    if whole <= 0 {
        return None;
    }
    Some(((part * 200 + whole) / (2 * whole)) as i32)
}

fn start_of_vn(day: NaiveDate) -> DateTime<Utc> {
    VN_TZ
        .from_local_datetime(&day.and_hms_opt(0, 0, 0).expect("valid midnight"))
        .single()
        .expect("+07:00 is unambiguous")
        .with_timezone(&Utc)
}

struct StatusCountRow {
    status: String,
    cnt: i64,
}

impl<'r> FromRow<'r, PgRow> for StatusCountRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            status: row.try_get("status")?,
            cnt: row.try_get("cnt")?,
        })
    }
}

struct PatientVisitCountRow {
    seen: i64,
    new_cnt: i64,
}

impl<'r> FromRow<'r, PgRow> for PatientVisitCountRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            seen: row.try_get("seen")?,
            new_cnt: row.try_get("new_cnt")?,
        })
    }
}

struct TaskDueRow {
    due_total: i64,
    due_resolved: i64,
}

impl<'r> FromRow<'r, PgRow> for TaskDueRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            due_total: row.try_get("due_total")?,
            due_resolved: row.try_get("due_resolved")?,
        })
    }
}

struct OverdueRow {
    overdue_tasks: i64,
    overdue_patients: i64,
}

impl<'r> FromRow<'r, PgRow> for OverdueRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            overdue_tasks: row.try_get("overdue_tasks")?,
            overdue_patients: row.try_get("overdue_patients")?,
        })
    }
}

struct ActivityAggRow {
    attempts: i64,
    contacted: i64,
    booked: i64,
}

impl<'r> FromRow<'r, PgRow> for ActivityAggRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            attempts: row.try_get("attempts")?,
            contacted: row.try_get("contacted")?,
            booked: row.try_get("booked")?,
        })
    }
}

fn push_appt_scope<'a>(
    qb: &mut QueryBuilder<'a, Postgres>,
    ctx: &ActionContext,
    starts: DateTime<Utc>,
    ends: DateTime<Utc>,
) {
    qb.push(" WHERE a.clinic_id = ");
    qb.push_bind(ctx.clinic_id);
    qb.push(" AND a.starts_at >= ");
    qb.push_bind(starts);
    qb.push(" AND a.starts_at < ");
    qb.push_bind(ends);
    if is_doctor_scoped(ctx) {
        match ctx.actor_user_id {
            Some(me) => {
                qb.push(" AND a.doctor_id = ");
                qb.push_bind(me);
            }
            None => {
                qb.push(" AND FALSE");
            }
        }
    }
}

async fn appointment_kpis_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    first: NaiveDate,
    last: NaiveDate,
) -> DomainResult<(AppointmentKpis, PatientKpis)> {
    let starts = start_of_vn(first);
    let ends = start_of_vn(last + Duration::days(1));

    let mut status_qb: QueryBuilder<'_, Postgres> =
        QueryBuilder::new("SELECT a.status, COUNT(*) AS cnt FROM clinic.appointment a");
    push_appt_scope(&mut status_qb, ctx, starts, ends);
    status_qb.push(" GROUP BY a.status");

    let rows: Vec<StatusCountRow> = status_qb
        .build_query_as()
        .fetch_all(&mut **tx)
        .await
        .map_err(map_db_err)?;

    let mut by_status: HashMap<String, i64> = HashMap::with_capacity(rows.len());
    let mut total = 0i64;
    for r in rows {
        total += r.cnt;
        by_status.insert(r.status, r.cnt);
    }

    let count = |statuses: &[AppointmentStatus]| -> i64 {
        statuses
            .iter()
            .map(|s| by_status.get(s.as_str()).copied().unwrap_or(0))
            .sum()
    };

    let appointments = AppointmentKpis {
        total,
        upcoming: count(&[AppointmentStatus::Booked, AppointmentStatus::Confirmed]),
        waiting: count(&[AppointmentStatus::Arrived]),
        in_progress: count(&[AppointmentStatus::InProgress]),
        completed: count(&[AppointmentStatus::Completed]),
        missed: count(&[AppointmentStatus::Missed]),
        cancelled: count(&[AppointmentStatus::Cancelled]),
        visits: count(&[
            AppointmentStatus::Arrived,
            AppointmentStatus::InProgress,
            AppointmentStatus::Completed,
        ]),
    };

    let mut visit_qb: QueryBuilder<'_, Postgres> = QueryBuilder::new(
        "SELECT \
            COUNT(DISTINCT a.patient_id) AS seen, \
            COUNT(DISTINCT CASE WHEN p.first_contact_at BETWEEN ",
    );
    visit_qb.push_bind(first);
    visit_qb.push(" AND ");
    visit_qb.push_bind(last);
    visit_qb.push(
        " THEN a.patient_id END) AS new_cnt \
         FROM clinic.appointment a \
         JOIN clinic.patient p ON p.id = a.patient_id AND p.clinic_id = a.clinic_id",
    );
    push_appt_scope(&mut visit_qb, ctx, starts, ends);
    visit_qb.push(" AND a.status = ANY(");
    visit_qb.push_bind(&VISIT_STATUSES[..]);
    visit_qb.push(")");

    let visit_counts: PatientVisitCountRow = visit_qb
        .build_query_as()
        .fetch_one(&mut **tx)
        .await
        .map_err(map_db_err)?;

    let patients = PatientKpis {
        seen: visit_counts.seen,
        new: visit_counts.new_cnt,
        returning: visit_counts.seen - visit_counts.new_cnt,
    };

    Ok((appointments, patients))
}

async fn care_kpis_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    first: NaiveDate,
    last: NaiveDate,
    today: NaiveDate,
) -> DomainResult<CareKpis> {
    let starts = start_of_vn(first);
    let ends = start_of_vn(last + Duration::days(1));
    let today_start = start_of_vn(today);

    let mut due_qb: QueryBuilder<'_, Postgres> = QueryBuilder::new(
        "SELECT \
            COUNT(*) AS due_total, \
            COUNT(CASE WHEN t.status = 'resolved' THEN 1 END) AS due_resolved \
         FROM clinic.crm_task t \
         WHERE t.clinic_id = ",
    );
    due_qb.push_bind(ctx.clinic_id);
    push_doctor_task_condition(&mut due_qb, ctx, "t");
    due_qb.push(" AND t.status = ANY(");
    due_qb.push_bind(&DUE_STATUSES[..]);
    due_qb.push(") AND t.due_at >= ");
    due_qb.push_bind(starts);
    due_qb.push(" AND t.due_at < ");
    due_qb.push_bind(ends);

    let due_row: TaskDueRow = due_qb
        .build_query_as()
        .fetch_one(&mut **tx)
        .await
        .map_err(map_db_err)?;

    let mut overdue_qb: QueryBuilder<'_, Postgres> = QueryBuilder::new(
        "SELECT \
            COUNT(*) AS overdue_tasks, \
            COUNT(DISTINCT t.patient_id) AS overdue_patients \
         FROM clinic.crm_task t \
         WHERE t.clinic_id = ",
    );
    overdue_qb.push_bind(ctx.clinic_id);
    push_doctor_task_condition(&mut overdue_qb, ctx, "t");
    overdue_qb.push(" AND t.status = ANY(");
    overdue_qb.push_bind(&OPEN_STATUSES[..]);
    overdue_qb.push(") AND t.due_at < ");
    overdue_qb.push_bind(today_start);

    let overdue_row: OverdueRow = overdue_qb
        .build_query_as()
        .fetch_one(&mut **tx)
        .await
        .map_err(map_db_err)?;

    let mut act_qb: QueryBuilder<'_, Postgres> = QueryBuilder::new(
        "SELECT \
            COUNT(*) AS attempts, \
            COUNT(CASE WHEN a.outcome IS NULL OR NOT (a.outcome = ANY(",
    );
    act_qb.push_bind(&NOT_REACHED_OUTCOMES[..]);
    act_qb.push(
        ")) THEN 1 END) AS contacted, \
            COUNT(CASE WHEN a.related_appointment_id IS NOT NULL THEN 1 END) AS booked \
         FROM clinic.crm_activity a \
         WHERE a.clinic_id = ",
    );
    act_qb.push_bind(ctx.clinic_id);
    act_qb.push(" AND a.occurred_at >= ");
    act_qb.push_bind(starts);
    act_qb.push(" AND a.occurred_at < ");
    act_qb.push_bind(ends);
    act_qb.push(" AND a.channel <> ");
    act_qb.push_bind(CrmChannel::InternalNote.as_str());
    push_patient_scope_subquery(&mut act_qb, ctx, "a.patient_id");

    let act_row: ActivityAggRow = act_qb
        .build_query_as()
        .fetch_one(&mut **tx)
        .await
        .map_err(map_db_err)?;

    Ok(CareKpis {
        tasks_due: due_row.due_total,
        tasks_resolved: due_row.due_resolved,
        followup_completion_pct: percent(due_row.due_resolved, due_row.due_total),
        overdue_tasks: overdue_row.overdue_tasks,
        overdue_patients: overdue_row.overdue_patients,
        contact_attempts: act_row.attempts,
        contacts_reached: act_row.contacted,
        contact_rate_pct: percent(act_row.contacted, act_row.attempts),
        booked_after_care: act_row.booked,
    })
}

/// Clinic or doctor-home KPIs (`appointment.read` fills `appointments` + `patients`;
/// `crm.task.read` fills `care`; doctors see their own appointments and D+7/scoped care).
pub async fn kpis(
    db: &ClinicDb,
    ctx: &ActionContext,
    range: DashboardRange,
) -> DomainResult<DashboardKpisOut> {
    require_any(ctx, &[Permission::AppointmentRead, Permission::CrmTaskRead])?;

    let today = today_vn();
    let (first, last) = range_days(range, today);

    let mut tx = db.begin().await?;
    let (appointments, patients) = if has_permission(ctx, Permission::AppointmentRead) {
        let (a, p) = appointment_kpis_tx(&mut tx, ctx, first, last).await?;
        (Some(a), Some(p))
    } else {
        (None, None)
    };
    let care = if has_permission(ctx, Permission::CrmTaskRead) {
        Some(care_kpis_tx(&mut tx, ctx, first, last, today).await?)
    } else {
        None
    };
    tx.commit().await.map_err(map_db_err)?;

    Ok(DashboardKpisOut {
        range,
        scope: if is_doctor_scoped(ctx) {
            DashboardScope::Doctor
        } else {
            DashboardScope::Clinic
        },
        starts_on: first,
        ends_on: last,
        appointments,
        patients,
        care,
    })
}
