//! External agent gateway actions behind `/api/v1/agent-gateway`.
//!
//! 1:1 Rust port of `pema/clinic/actions/agent_gateway.py` enforcing boundary invariants L1–L5:
//! - The agent acts strictly for one chat link (`channel` + `external_id` -> `clinic.patient_channel`).
//! - Responses NEVER expose patient name, phone, doctor, patient_id, cancel_reason, or internal note.
//! - `save_contact` creates a new patient (`source = "agent:<channel>"`) on first call and NEVER
//!   matches by phone against existing patients; subsequent calls only update `messaging` consent.
//! - `book` and `reschedule` require `Idempotency-Key`, enforce `MAX_UPCOMING` / `MAX_MOVES` and
//!   advisory capacity + booking locks, and reuse `crm_feat_appointments::{book_in_tx, validate_and_check_tx}`.
//! - `confirm` and `cancel` reuse `crm_feat_appointments::transition_tx`.
//! - Outbound `clinic.agent_event` rows are written strictly inside transactions and ONLY when
//!   `state.settings.agent_events_enabled()` (L3).

use std::str::FromStr;

use chrono::{DateTime, Duration, NaiveDate, NaiveTime, TimeZone, Utc};
use crm_auth_http::CrmHttpState;
use crm_contracts::agent_gateway::{
    AgentAppointmentOut, AgentBooking, AgentCancel, AgentReschedule, ContactOut, ContactSave,
    FreeDay, FreeSlotsOut, ReminderOut,
};
use crm_contracts::appointments::{AppointmentCreate, AppointmentStatus, AppointmentTransition};
use crm_contracts::common::{now_vn, to_vn, JsonObject, VnDatetime, VN_TZ};
use crm_contracts::errors::{DomainError, DomainResult, ErrorCode};
use crm_contracts::roles::{ActionContext, Permission};
use crm_contracts::require;
use crm_db_core::audit;
use crm_db_core::{
    current_messages_consent_tx, enqueue_appointment_event_tx, enqueue_person_event_tx,
    is_unique_violation, map_db_err, map_pure_domain_err, next_patient_code_tx, not_found, now_utc,
    today_vn, version_conflict, ClinicDb,
};
use crm_domain::appointments as rules;
use crm_domain::phone::normalize_vn_phone;
use crm_feat_appointments::{
    announce, book_in_tx, transition_tx, validate_and_check_tx, AppointmentRow, DOCTOR_ROLES,
    FREE_STATUSES_STR, MAX_DURATION_MIN,
};
use serde_json::json;
use sqlx::postgres::PgRow;
use sqlx::{Acquire, FromRow, Postgres, Row, Transaction};
use uuid::Uuid;

pub const SLOT_STEP_MIN: i64 = 15;
pub const MIN_LEAD_MIN: i64 = 30;
pub const MAX_DAYS: i32 = 14;
pub const MAX_UPCOMING: usize = 2;
pub const MAX_MOVES: i64 = 3;
pub const MAX_LISTED: i64 = 10;
pub const MAX_REMINDERS: i64 = 500;
pub const MAX_RECENT: i64 = 3;
pub const RECENT_WINDOW_DAYS: i64 = 7;
pub const ACTIVE_STATUSES: &[&str] = &["booked", "confirmed"];
pub const MESSAGING_KIND: &str = "messaging";
pub const CODE_RETRIES: usize = 5;

const MAX_FULL_NAME_LEN: usize = 120;
const MAX_PHONE_LEN: usize = 32;
const MAX_BOOKING_NOTE_LEN: usize = 500;
const MAX_CANCEL_REASON_LEN: usize = 200;

struct PatientChannelRow {
    id: Uuid,
    patient_id: Uuid,
}

impl<'r> FromRow<'r, PgRow> for PatientChannelRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            patient_id: row.try_get("patient_id")?,
        })
    }
}

struct VisitWindowRow {
    starts_at: DateTime<Utc>,
    duration_min: i32,
}

impl<'r> FromRow<'r, PgRow> for VisitWindowRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            starts_at: row.try_get("starts_at")?,
            duration_min: row.try_get("duration_min")?,
        })
    }
}

struct NewPatientRow {
    id: Uuid,
    code: String,
}

impl<'r> FromRow<'r, PgRow> for NewPatientRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            code: row.try_get("code")?,
        })
    }
}

struct ReminderDbRow {
    appointment_id: Uuid,
    channel: String,
    external_id: String,
    starts_at: DateTime<Utc>,
    duration_min: i32,
    status: String,
    updated_at: DateTime<Utc>,
}

impl<'r> FromRow<'r, PgRow> for ReminderDbRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            appointment_id: row.try_get("appointment_id")?,
            channel: row.try_get("channel")?,
            external_id: row.try_get("external_id")?,
            starts_at: row.try_get("starts_at")?,
            duration_min: row.try_get("duration_min")?,
            status: row.try_get("status")?,
            updated_at: row.try_get("updated_at")?,
        })
    }
}

fn combine_vn(day: NaiveDate, clock: NaiveTime) -> VnDatetime {
    VN_TZ
        .from_local_datetime(&day.and_time(clock))
        .single()
        .expect("fixed +07:00 offset has no DST ambiguity")
}

fn agent_out(row: &AppointmentRow) -> DomainResult<AgentAppointmentOut> {
    Ok(AgentAppointmentOut {
        id: row.id,
        starts_at: to_vn(row.starts_at),
        duration_min: row.duration_min,
        status: row.status_enum()?,
    })
}

fn need_idempotency_key(ctx: &ActionContext) -> DomainResult<()> {
    if ctx
        .idempotency_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none()
    {
        return Err(DomainError::validation_failed("Thiếu Idempotency-Key."));
    }
    Ok(())
}

async fn lock_key_tx(tx: &mut Transaction<'_, Postgres>, key: &str) -> DomainResult<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(key)
        .execute(&mut **tx)
        .await
        .map_err(map_db_err)?;
    Ok(())
}

async fn find_link_tx(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
    channel: &str,
    external_id: &str,
) -> DomainResult<Option<PatientChannelRow>> {
    sqlx::query_as(
        r#"
        SELECT id, patient_id
        FROM clinic.patient_channel
        WHERE clinic_id = $1
          AND channel = $2
          AND external_id = $3
        "#,
    )
    .bind(clinic_id)
    .bind(channel)
    .bind(external_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)
}

async fn require_link_tx(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
    channel: &str,
    external_id: &str,
) -> DomainResult<PatientChannelRow> {
    find_link_tx(tx, clinic_id, channel, external_id)
        .await?
        .ok_or_else(|| {
            DomainError::invalid_state(
                "Chưa lưu liên hệ của người này: lưu tên và số điện thoại trước.",
            )
        })
}

async fn own_appointment_tx(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
    patient_id: Uuid,
    appointment_id: Uuid,
) -> DomainResult<AppointmentRow> {
    let row: Option<AppointmentRow> = sqlx::query_as(
        r#"
        SELECT
            id, clinic_id, patient_id, doctor_id, room_id, starts_at, duration_min,
            status, note, cancel_reason, cancelled_at, missed_at, created_by, version, updated_at
        FROM clinic.appointment
        WHERE id = $1
          AND clinic_id = $2
          AND patient_id = $3
        "#,
    )
    .bind(appointment_id)
    .bind(clinic_id)
    .bind(patient_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    row.ok_or_else(|| not_found("lịch hẹn"))
}

fn check_changeable(row: &AppointmentRow) -> DomainResult<()> {
    if !ACTIVE_STATUSES.contains(&row.status.as_str()) || row.starts_at <= now_utc() {
        return Err(DomainError::invalid_state(
            "Lịch này đã qua, đã hủy hoặc đã bắt đầu; không đổi được nữa.",
        ));
    }
    Ok(())
}

fn check_agent_time(starts_at: VnDatetime, duration_min: i32) -> DomainResult<()> {
    let clock = now_vn();
    rules::validate_slot(starts_at, i64::from(duration_min), clock, true)
        .map_err(map_pure_domain_err)?;
    if starts_at < clock + Duration::minutes(MIN_LEAD_MIN) {
        return Err(DomainError::validation_failed(
            "Giờ hẹn phải cách bây giờ ít nhất 30 phút.",
        ));
    }
    Ok(())
}

async fn count_active_doctors_tx(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
) -> DomainResult<usize> {
    let count: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM clinic.user_account
        WHERE clinic_id = $1
          AND active IS TRUE
          AND role = ANY($2)
        "#,
    )
    .bind(clinic_id)
    .bind(DOCTOR_ROLES)
    .fetch_one(&mut **tx)
    .await
    .map_err(map_db_err)?;

    Ok(usize::try_from(count.max(0)).unwrap_or(0))
}

async fn load_active_visits_tx(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
    start: VnDatetime,
    end: VnDatetime,
    exclude: Option<Uuid>,
) -> DomainResult<Vec<(DateTime<Utc>, DateTime<Utc>)>> {
    let start_utc = start.with_timezone(&Utc);
    let end_utc = end.with_timezone(&Utc);
    let lookback_utc = start_utc - Duration::minutes(MAX_DURATION_MIN);

    let rows: Vec<VisitWindowRow> = sqlx::query_as(
        r#"
        SELECT starts_at, duration_min
        FROM clinic.appointment
        WHERE clinic_id = $1
          AND NOT (status = ANY($2))
          AND starts_at < $3
          AND starts_at > $4
          AND ($5::uuid IS NULL OR id <> $5)
        "#,
    )
    .bind(clinic_id)
    .bind(FREE_STATUSES_STR)
    .bind(end_utc)
    .bind(lookback_utc)
    .bind(exclude)
    .fetch_all(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let visit_end = row.starts_at + Duration::minutes(i64::from(row.duration_min));
        if visit_end > start_utc {
            out.push((row.starts_at, visit_end));
        }
    }
    Ok(out)
}

fn count_overlapping(
    visits: &[(DateTime<Utc>, DateTime<Utc>)],
    start: VnDatetime,
    end: VnDatetime,
) -> usize {
    let s_utc = start.with_timezone(&Utc);
    let e_utc = end.with_timezone(&Utc);
    visits
        .iter()
        .filter(|&&(vs, ve)| vs < e_utc && ve > s_utc)
        .count()
}

async fn check_capacity_tx(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
    starts_at: VnDatetime,
    duration_min: i32,
    exclude: Option<Uuid>,
) -> DomainResult<()> {
    lock_key_tx(tx, &format!("appt:{clinic_id}:agent-capacity")).await?;
    let end = starts_at + Duration::minutes(i64::from(duration_min));
    let visits = load_active_visits_tx(tx, clinic_id, starts_at, end, exclude).await?;
    let taken = count_overlapping(&visits, starts_at, end);
    let doctors = count_active_doctors_tx(tx, clinic_id).await?;
    if taken >= doctors {
        let mut details = JsonObject::new();
        details.insert("conflict".to_string(), json!("capacity"));
        return Err(DomainError::with_details(
            ErrorCode::AppointmentConflict,
            "Giờ này vừa hết chỗ; hãy chọn giờ khác.",
            details,
        ));
    }
    Ok(())
}

async fn load_upcoming_tx(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
    patient_id: Uuid,
) -> DomainResult<Vec<AppointmentRow>> {
    sqlx::query_as(
        r#"
        SELECT
            id, clinic_id, patient_id, doctor_id, room_id, starts_at, duration_min,
            status, note, cancel_reason, cancelled_at, missed_at, created_by, version, updated_at
        FROM clinic.appointment
        WHERE clinic_id = $1
          AND patient_id = $2
          AND status = ANY($3)
          AND starts_at > $4
        ORDER BY starts_at ASC, id ASC
        LIMIT $5
        "#,
    )
    .bind(clinic_id)
    .bind(patient_id)
    .bind(ACTIVE_STATUSES)
    .bind(now_utc())
    .bind(MAX_LISTED)
    .fetch_all(&mut **tx)
    .await
    .map_err(map_db_err)
}

async fn load_recent_others_tx(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
    patient_id: Uuid,
) -> DomainResult<Vec<AppointmentRow>> {
    let since = now_utc() - Duration::days(RECENT_WINDOW_DAYS);
    sqlx::query_as(
        r#"
        SELECT
            id, clinic_id, patient_id, doctor_id, room_id, starts_at, duration_min,
            status, note, cancel_reason, cancelled_at, missed_at, created_by, version, updated_at
        FROM clinic.appointment
        WHERE clinic_id = $1
          AND patient_id = $2
          AND NOT (status = ANY($3))
          AND updated_at > $4
        ORDER BY updated_at DESC, id ASC
        LIMIT $5
        "#,
    )
    .bind(clinic_id)
    .bind(patient_id)
    .bind(ACTIVE_STATUSES)
    .bind(since)
    .bind(MAX_RECENT)
    .fetch_all(&mut **tx)
    .await
    .map_err(map_db_err)
}

async fn new_patient_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    full_name: &str,
    phone: &str,
    channel: &str,
) -> DomainResult<NewPatientRow> {
    let first_contact_at = today_vn();
    let source = format!("agent:{channel}");

    for _ in 0..CODE_RETRIES {
        let code = next_patient_code_tx(&mut **tx, ctx.clinic_id).await?;
        let mut sp = tx.begin().await.map_err(map_db_err)?;
        let inserted: Result<NewPatientRow, sqlx::Error> = sqlx::query_as(
            r#"
            INSERT INTO clinic.patient (
                clinic_id, code, full_name, phone, first_contact_at, source
            )
            VALUES ($1, $2, $3, $4, $5, $6)
            RETURNING id, code
            "#,
        )
        .bind(ctx.clinic_id)
        .bind(&code)
        .bind(full_name)
        .bind(phone)
        .bind(first_contact_at)
        .bind(&source)
        .fetch_one(&mut *sp)
        .await;

        match inserted {
            Ok(row) => {
                sp.commit().await.map_err(map_db_err)?;
                return Ok(row);
            }
            Err(err) if is_unique_violation(&err) => {
                sp.rollback().await.map_err(map_db_err)?;
                continue;
            }
            Err(err) => return Err(map_db_err(err)),
        }
    }

    Err(DomainError::internal(
        "Không tạo được mã bệnh nhân. Vui lòng thử lại.",
    ))
}

/// Free 15-minute start times for the upcoming `days` (1..=14), at least `MIN_LEAD_MIN` ahead,
/// while overlapping active visits are strictly fewer than active doctors.
pub async fn free_slots(
    state: &CrmHttpState,
    ctx: &ActionContext,
    day_from: NaiveDate,
    days: i32,
    duration_min: i32,
) -> DomainResult<FreeSlotsOut> {
    require(ctx, Permission::AgentSlotsRead)?;
    if !(1..=MAX_DAYS).contains(&days) {
        return Err(DomainError::validation_failed(format!(
            "Chỉ xem được từ 1 đến {MAX_DAYS} ngày."
        )));
    }
    if !(5..=480).contains(&duration_min) {
        return Err(DomainError::validation_failed("Thời lượng không hợp lệ."));
    }

    let clock = now_vn();
    let first = day_from.max(clock.date_naive());
    let opens = combine_vn(first, rules::work_start());
    let closes = combine_vn(first + Duration::days(i64::from(days) - 1), rules::work_end());

    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut tx = db.begin().await?;
    let doctors = count_active_doctors_tx(&mut tx, ctx.clinic_id).await?;
    let visits = load_active_visits_tx(&mut tx, ctx.clinic_id, opens, closes, None).await?;
    tx.commit().await.map_err(map_db_err)?;

    let step = Duration::minutes(SLOT_STEP_MIN);
    let length = Duration::minutes(i64::from(duration_min));
    let min_start = clock + Duration::minutes(MIN_LEAD_MIN);

    let mut out_days = Vec::with_capacity(usize::try_from(days).unwrap_or(0));
    for offset in 0..days {
        let day = first + Duration::days(i64::from(offset));
        let day_close = combine_vn(day, rules::work_end());
        let mut start = combine_vn(day, rules::work_start());
        let mut starts = Vec::new();
        while start + length <= day_close {
            if rules::validate_slot(start, i64::from(duration_min), clock, true).is_ok()
                && start >= min_start
                && count_overlapping(&visits, start, start + length) < doctors
            {
                starts.push(start);
            }
            start += step;
        }
        out_days.push(FreeDay { day, starts });
    }

    Ok(FreeSlotsOut {
        duration_min,
        days: out_days,
    })
}

/// Save a chat contact once (creating a new patient with `source = "agent:<channel>"` and
/// `clinic.patient_channel` link without ever merging by phone). Subsequent calls leave the
/// patient untouched and only record `messaging` consent changes.
pub async fn save_contact(
    state: &CrmHttpState,
    ctx: &ActionContext,
    channel: &str,
    external_id: &str,
    payload: ContactSave,
) -> DomainResult<ContactOut> {
    require(ctx, Permission::AgentContactWrite)?;

    let full_name = payload.full_name.trim();
    let phone_raw = payload.phone.trim();
    if full_name.is_empty()
        || full_name.chars().count() > MAX_FULL_NAME_LEN
        || phone_raw.is_empty()
        || phone_raw.chars().count() > MAX_PHONE_LEN
    {
        return Err(DomainError::validation_failed(
            "Dữ liệu gửi lên không hợp lệ.",
        ));
    }

    let phone = normalize_vn_phone(phone_raw).ok_or_else(|| {
        DomainError::validation_failed(
            "Số điện thoại không hợp lệ: cần số di động hoặc số bàn Việt Nam.",
        )
    })?;

    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut tx = db.begin().await?;

    lock_key_tx(
        &mut tx,
        &format!("agent-gw:{}:{channel}:{external_id}", ctx.clinic_id),
    )
    .await?;

    let existing_link = find_link_tx(&mut tx, ctx.clinic_id, channel, external_id).await?;
    let created = existing_link.is_none();

    let link = match existing_link {
        Some(found) => found,
        None => {
            let patient = new_patient_tx(&mut tx, ctx, full_name, &phone, channel).await?;

            let mut p_details = JsonObject::new();
            p_details.insert("code".to_string(), json!(patient.code));
            audit::record(
                &mut tx,
                ctx,
                "patient.create",
                "patient",
                Some(&patient.id.to_string()),
                Some(p_details),
            )
            .await?;

            let link: PatientChannelRow = sqlx::query_as(
                r#"
                INSERT INTO clinic.patient_channel (clinic_id, channel, external_id, patient_id)
                VALUES ($1, $2, $3, $4)
                RETURNING id, patient_id
                "#,
            )
            .bind(ctx.clinic_id)
            .bind(channel)
            .bind(external_id)
            .bind(patient.id)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_db_err)?;

            let mut l_details = JsonObject::new();
            l_details.insert("patient_id".to_string(), json!(patient.id.to_string()));
            l_details.insert("channel".to_string(), json!(channel));
            audit::record(
                &mut tx,
                ctx,
                "patient_channel.create",
                "patient_channel",
                Some(&link.id.to_string()),
                Some(l_details),
            )
            .await?;

            link
        }
    };

    let mut consent =
        current_messages_consent_tx(&mut *tx, ctx.clinic_id, link.patient_id).await?;
    let mut enqueued_person_events = 0usize;

    if let Some(wanted) = payload.messages_consent {
        if Some(wanted) != consent {
            let stamp = now_utc();
            let granted_at = if wanted { Some(stamp) } else { None };
            let revoked_at = if wanted { None } else { Some(stamp) };
            let source = format!("agent:{channel}");

            let consent_id: Uuid = sqlx::query_scalar(
                r#"
                INSERT INTO clinic.consent (
                    clinic_id, patient_id, kind, granted, granted_at, revoked_at, source
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7)
                RETURNING id
                "#,
            )
            .bind(ctx.clinic_id)
            .bind(link.patient_id)
            .bind(MESSAGING_KIND)
            .bind(wanted)
            .bind(granted_at)
            .bind(revoked_at)
            .bind(source)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_db_err)?;

            let mut c_details = JsonObject::new();
            c_details.insert("patient_id".to_string(), json!(link.patient_id.to_string()));
            c_details.insert("kind".to_string(), json!(MESSAGING_KIND));
            c_details.insert("granted".to_string(), json!(wanted));
            audit::record(
                &mut tx,
                ctx,
                "consent.record",
                "consent",
                Some(&consent_id.to_string()),
                Some(c_details),
            )
            .await?;

            enqueued_person_events = enqueue_person_event_tx(
                &mut tx,
                &state.settings,
                ctx,
                link.patient_id,
                Some(wanted),
            )
            .await?;
            consent = Some(wanted);
        }
    }

    tx.commit().await.map_err(map_db_err)?;

    if enqueued_person_events > 0 {
        state.wake_agent_events();
    }

    Ok(ContactOut {
        created,
        messages_consent: consent,
    })
}

/// List the chat person's upcoming active appointments followed by up to 3 recent non-active ones
/// from the last 7 days. Never returns notes, cancel reasons, doctor, or PII.
pub async fn my_appointments(
    state: &CrmHttpState,
    ctx: &ActionContext,
    channel: &str,
    external_id: &str,
) -> DomainResult<Vec<AgentAppointmentOut>> {
    require(ctx, Permission::AgentAppointmentRead)?;

    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut tx = db.begin().await?;

    let Some(link) = find_link_tx(&mut tx, ctx.clinic_id, channel, external_id).await? else {
        tx.commit().await.map_err(map_db_err)?;
        return Ok(Vec::new());
    };

    let upcoming = load_upcoming_tx(&mut tx, ctx.clinic_id, link.patient_id).await?;
    let recent = load_recent_others_tx(&mut tx, ctx.clinic_id, link.patient_id).await?;
    tx.commit().await.map_err(map_db_err)?;

    let mut out = Vec::with_capacity(upcoming.len() + recent.len());
    for row in upcoming.iter().chain(recent.iter()) {
        out.push(agent_out(row)?);
    }
    Ok(out)
}

/// Book a new appointment for the linked chat person (requires `Idempotency-Key`, enforces
/// `MAX_UPCOMING`, capacity lock, and `crm_feat_appointments::book_in_tx`).
pub async fn book(
    state: &CrmHttpState,
    ctx: &ActionContext,
    channel: &str,
    external_id: &str,
    payload: AgentBooking,
) -> DomainResult<AgentAppointmentOut> {
    require(ctx, Permission::AgentBookingWrite)?;
    need_idempotency_key(ctx)?;

    if !(5..=480).contains(&payload.duration_min) {
        return Err(DomainError::validation_failed(
            "Dữ liệu gửi lên không hợp lệ.",
        ));
    }
    let note = match payload.note.as_deref() {
        None => None,
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.chars().count() > MAX_BOOKING_NOTE_LEN {
                return Err(DomainError::validation_failed(
                    "Dữ liệu gửi lên không hợp lệ.",
                ));
            }
            Some(trimmed.to_string())
        }
    };

    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut tx = db.begin().await?;

    let link = require_link_tx(&mut tx, ctx.clinic_id, channel, external_id).await?;

    if let Some(replayed) = audit::find_replayed_entity(&mut tx, ctx, "appointment.create").await? {
        let replayed_id = Uuid::parse_str(&replayed).map_err(|_| {
            tracing::error!("invalid replayed appointment uuid in clinic.audit_log");
            DomainError::internal("Dữ liệu nhật ký kiểm toán không hợp lệ.")
        })?;
        let row = own_appointment_tx(&mut tx, ctx.clinic_id, link.patient_id, replayed_id).await?;
        let out = agent_out(&row)?;
        tx.commit().await.map_err(map_db_err)?;
        return Ok(out);
    }

    check_agent_time(payload.starts_at, payload.duration_min)?;
    check_capacity_tx(
        &mut tx,
        ctx.clinic_id,
        payload.starts_at,
        payload.duration_min,
        None,
    )
    .await?;

    let upcoming = load_upcoming_tx(&mut tx, ctx.clinic_id, link.patient_id).await?;
    if upcoming.len() >= MAX_UPCOMING {
        return Err(DomainError::invalid_state(format!(
            "Người này đã có {MAX_UPCOMING} lịch sắp tới; hãy dời hoặc hủy một lịch trước."
        )));
    }

    let create_req = AppointmentCreate {
        patient_id: link.patient_id,
        doctor_id: None,
        room_id: None,
        starts_at: payload.starts_at,
        duration_min: payload.duration_min,
        note,
        crm_task_id: None,
    };
    let (row, _) = book_in_tx(&mut tx, &state.settings, ctx, &create_req).await?;
    let created = agent_out(&row)?;
    let patient_id = row.patient_id;

    tx.commit().await.map_err(map_db_err)?;

    announce(state, created.id, patient_id, "create", created.status);
    Ok(created)
}

/// Reschedule a coming visit of the linked chat person (requires `Idempotency-Key`, enforces
/// `MAX_MOVES`, capacity lock, and `crm_feat_appointments::validate_and_check_tx`).
pub async fn reschedule(
    state: &CrmHttpState,
    ctx: &ActionContext,
    channel: &str,
    external_id: &str,
    appointment_id: Uuid,
    payload: AgentReschedule,
) -> DomainResult<AgentAppointmentOut> {
    require(ctx, Permission::AgentAppointmentChange)?;
    need_idempotency_key(ctx)?;

    if let Some(d) = payload.duration_min {
        if !(5..=480).contains(&d) {
            return Err(DomainError::validation_failed(
                "Dữ liệu gửi lên không hợp lệ.",
            ));
        }
    }

    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut tx = db.begin().await?;

    let link = require_link_tx(&mut tx, ctx.clinic_id, channel, external_id).await?;
    let row = own_appointment_tx(&mut tx, ctx.clinic_id, link.patient_id, appointment_id).await?;

    let entity_id = row.id.to_string();
    if audit::find_replay(&mut tx, ctx, "appointment.update", &entity_id).await? {
        let out = agent_out(&row)?;
        tx.commit().await.map_err(map_db_err)?;
        return Ok(out);
    }

    check_changeable(&row)?;

    let moves: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM clinic.audit_log
        WHERE clinic_id = $1
          AND action = 'appointment.update'
          AND entity_id = $2
          AND actor_type = $3
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(&entity_id)
    .bind(ctx.actor_type.as_str())
    .fetch_one(&mut *tx)
    .await
    .map_err(map_db_err)?;

    if moves >= MAX_MOVES {
        return Err(DomainError::invalid_state(format!(
            "Lịch này đã dời {MAX_MOVES} lần; nhân viên sẽ liên hệ để xếp lại."
        )));
    }

    let duration = payload.duration_min.unwrap_or(row.duration_min);
    check_agent_time(payload.starts_at, duration)?;
    check_capacity_tx(
        &mut tx,
        ctx.clinic_id,
        payload.starts_at,
        duration,
        Some(row.id),
    )
    .await?;

    validate_and_check_tx(
        &mut tx,
        ctx,
        row.patient_id,
        row.doctor_id,
        payload.starts_at,
        duration,
        Some(row.id),
        true,
        row.room_id,
    )
    .await?;

    let updated: Option<AppointmentRow> = sqlx::query_as(
        r#"
        UPDATE clinic.appointment
        SET starts_at = $1,
            duration_min = $2,
            version = version + 1
        WHERE id = $3
          AND clinic_id = $4
          AND version = $5
        RETURNING
            id, clinic_id, patient_id, doctor_id, room_id, starts_at, duration_min,
            status, note, cancel_reason, cancelled_at, missed_at, created_by, version, updated_at
        "#,
    )
    .bind(payload.starts_at.with_timezone(&Utc))
    .bind(duration)
    .bind(row.id)
    .bind(ctx.clinic_id)
    .bind(row.version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let updated = updated.ok_or_else(version_conflict)?;

    let mut details = JsonObject::new();
    details.insert(
        "changed_fields".to_string(),
        json!(["starts_at", "duration_min"]),
    );
    audit::record(
        &mut tx,
        ctx,
        "appointment.update",
        "appointment",
        Some(&updated.id.to_string()),
        Some(details),
    )
    .await?;

    let snapshot = updated.to_event_snapshot()?;
    enqueue_appointment_event_tx(&mut tx, &state.settings, ctx, &snapshot).await?;
    let moved = agent_out(&updated)?;
    let patient_id = updated.patient_id;

    tx.commit().await.map_err(map_db_err)?;

    announce(state, moved.id, patient_id, "update", moved.status);

    Ok(moved)
}

/// Confirm a coming visit of the linked chat person (idempotent when already `confirmed`).
pub async fn confirm(
    state: &CrmHttpState,
    ctx: &ActionContext,
    channel: &str,
    external_id: &str,
    appointment_id: Uuid,
) -> DomainResult<AgentAppointmentOut> {
    require(ctx, Permission::AgentAppointmentChange)?;

    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut tx = db.begin().await?;

    let link = require_link_tx(&mut tx, ctx.clinic_id, channel, external_id).await?;
    let row = own_appointment_tx(&mut tx, ctx.clinic_id, link.patient_id, appointment_id).await?;
    check_changeable(&row)?;

    if row.status == AppointmentStatus::Confirmed.as_str() {
        let out = agent_out(&row)?;
        tx.commit().await.map_err(map_db_err)?;
        return Ok(out);
    }

    let req = AppointmentTransition {
        version: row.version,
        reason: None,
    };
    let (done, did_change) = transition_tx(
        &mut tx,
        &state.settings,
        ctx,
        appointment_id,
        &req,
        "confirm",
        Permission::AgentAppointmentChange,
        &[AppointmentStatus::Booked],
        AppointmentStatus::Confirmed,
        false,
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;

    if did_change {
        announce(state, done.id, done.patient_id, "confirm", done.status);
    }

    Ok(AgentAppointmentOut {
        id: done.id,
        starts_at: done.starts_at,
        duration_min: done.duration_min,
        status: done.status,
    })
}

/// Cancel a coming visit of the linked chat person with a prefixed reason.
pub async fn cancel(
    state: &CrmHttpState,
    ctx: &ActionContext,
    channel: &str,
    external_id: &str,
    appointment_id: Uuid,
    payload: AgentCancel,
) -> DomainResult<AgentAppointmentOut> {
    require(ctx, Permission::AgentAppointmentChange)?;

    let reason = payload.reason.trim();
    if reason.is_empty() || reason.chars().count() > MAX_CANCEL_REASON_LEN {
        return Err(DomainError::validation_failed(
            "Dữ liệu gửi lên không hợp lệ.",
        ));
    }

    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut tx = db.begin().await?;

    let link = require_link_tx(&mut tx, ctx.clinic_id, channel, external_id).await?;
    let row = own_appointment_tx(&mut tx, ctx.clinic_id, link.patient_id, appointment_id).await?;
    check_changeable(&row)?;

    let req = AppointmentTransition {
        version: row.version,
        reason: Some(format!("Khách hủy qua chat: {reason}")),
    };
    let (done, did_change) = transition_tx(
        &mut tx,
        &state.settings,
        ctx,
        appointment_id,
        &req,
        "cancel",
        Permission::AgentAppointmentChange,
        &[AppointmentStatus::Booked, AppointmentStatus::Confirmed],
        AppointmentStatus::Cancelled,
        true,
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;

    if did_change {
        announce(state, done.id, done.patient_id, "cancel", done.status);
    }

    Ok(AgentAppointmentOut {
        id: done.id,
        starts_at: done.starts_at,
        duration_min: done.duration_min,
        status: done.status,
    })
}

/// Upcoming active visits within `hours` (1..=48) of linked people whose latest `messaging`
/// consent is `granted = true`. Carries IDs, channel, external_id, and timestamps only (L3).
pub async fn reminders(
    state: &CrmHttpState,
    ctx: &ActionContext,
    hours: i32,
) -> DomainResult<Vec<ReminderOut>> {
    require(ctx, Permission::AgentRemindersRead)?;
    if !(1..=48).contains(&hours) {
        return Err(DomainError::validation_failed(
            "Chỉ xem được từ 1 đến 48 giờ tới.",
        ));
    }

    let clock = now_utc();
    let until = clock + Duration::hours(i64::from(hours));

    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut tx = db.begin().await?;

    let rows: Vec<ReminderDbRow> = sqlx::query_as(
        r#"
        WITH latest_consent AS (
            SELECT DISTINCT ON (patient_id) patient_id, granted
            FROM clinic.consent
            WHERE clinic_id = $1
              AND kind = $2
            ORDER BY patient_id, created_at DESC, id DESC
        )
        SELECT
            a.id AS appointment_id,
            pc.channel,
            pc.external_id,
            a.starts_at,
            a.duration_min,
            a.status,
            a.updated_at
        FROM clinic.appointment a
        JOIN clinic.patient_channel pc
          ON pc.patient_id = a.patient_id AND pc.clinic_id = a.clinic_id
        JOIN latest_consent c
          ON c.patient_id = a.patient_id
        WHERE a.clinic_id = $1
          AND a.status = ANY($3)
          AND a.starts_at > $4
          AND a.starts_at <= $5
          AND c.granted IS TRUE
        ORDER BY a.starts_at ASC, a.id ASC
        LIMIT $6
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(MESSAGING_KIND)
    .bind(ACTIVE_STATUSES)
    .bind(clock)
    .bind(until)
    .bind(MAX_REMINDERS)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    tx.commit().await.map_err(map_db_err)?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let status = AppointmentStatus::from_str(&row.status).map_err(|_| {
            tracing::error!(status = %row.status, "invalid appointment status in reminders query");
            DomainError::internal("Dữ liệu lịch hẹn không hợp lệ.")
        })?;
        out.push(ReminderOut {
            appointment_id: row.appointment_id,
            channel: row.channel,
            external_id: row.external_id,
            starts_at: to_vn(row.starts_at),
            duration_min: row.duration_min,
            status,
            updated_at: to_vn(row.updated_at),
        });
    }

    Ok(out)
}
