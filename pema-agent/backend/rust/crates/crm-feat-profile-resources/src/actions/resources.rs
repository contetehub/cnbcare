//! Doctors, treatment rooms, and room blocks ("Bác sĩ & phòng").
//!
//! 1:1 Rust port of `pema/clinic/actions/resources.py`.

use std::collections::HashMap;
use std::sync::LazyLock;

use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveTime, TimeZone, Timelike, Utc};
use crm_auth_http::extractors::VALIDATION_FAILED_MESSAGE;
use crm_contracts::catalog::{
    DoctorResourceOut, ResourcesOut, RoomBlockCreate, RoomBlockOut, RoomCreate, RoomOut,
    RoomUpdate, ShiftIntervalOut, HHMM_PATTERN,
};
use crm_contracts::common::{to_vn, JsonObject, VN_TZ};
use crm_contracts::errors::{DomainError, DomainResult, ErrorCode};
use crm_contracts::{require, require_any, ActionContext, Permission};
use crm_db_core::{
    audit, check_version, is_unique_violation, map_db_err, not_found, today_vn, version_conflict,
    ClinicDb, FREE_APPOINTMENT_STATUSES,
};
use regex::Regex;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::{FromRow, Postgres, Row, Transaction};
use uuid::Uuid;

pub const READ_PERMISSIONS: &[Permission] = &[Permission::AppointmentRead, Permission::AdminRules];
pub const WEEKDAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

const MAX_ROOM_NAME_CHARS: usize = 120;
const MIN_ROOM_CAPACITY: i32 = 1;
const MAX_ROOM_CAPACITY: i32 = 20;
const MAX_BLOCK_REASON_CHARS: usize = 200;

static HHMM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(HHMM_PATTERN).expect("valid HH:MM regex"));

fn block_from() -> NaiveTime {
    NaiveTime::from_hms_opt(8, 0, 0).expect("08:00 is valid")
}

fn block_to() -> NaiveTime {
    NaiveTime::from_hms_opt(18, 0, 0).expect("18:00 is valid")
}

fn format_hhmm(value: NaiveTime) -> String {
    value.format("%H:%M").to_string()
}

fn parse_hhmm_minutes(value: &str) -> Option<i32> {
    if !HHMM_RE.is_match(value) {
        return None;
    }
    let hours: i32 = value.get(0..2)?.parse().ok()?;
    let mins: i32 = value.get(3..5)?.parse().ok()?;
    Some(hours * 60 + mins)
}

fn parse_hhmm_time(value: &str) -> Option<NaiveTime> {
    if !HHMM_RE.is_match(value) {
        return None;
    }
    NaiveTime::parse_from_str(value, "%H:%M").ok()
}

/// Extract weekday shift intervals from `clinic.staff_profiles.shift` JSONB for `day`.
pub fn shift_for(shift: Option<&Value>, day: NaiveDate) -> Vec<ShiftIntervalOut> {
    let Some(days) = shift.and_then(Value::as_object) else {
        return Vec::new();
    };
    let weekday_key = WEEKDAYS[day.weekday().num_days_from_monday() as usize];
    let Some(items) = days.get(weekday_key).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let (Some(start), Some(end)) = (
            obj.get("start").and_then(Value::as_str),
            obj.get("end").and_then(Value::as_str),
        ) else {
            continue;
        };
        out.push(ShiftIntervalOut {
            start: start.to_string(),
            end: end.to_string(),
        });
    }
    out
}

/// Total shift minutes across intervals; an end earlier than the start wraps past midnight.
pub fn shift_minutes(intervals: &[ShiftIntervalOut]) -> i32 {
    let mut total = 0_i32;
    for interval in intervals {
        if let (Some(start_min), Some(end_min)) = (
            parse_hhmm_minutes(&interval.start),
            parse_hhmm_minutes(&interval.end),
        ) {
            total += (end_min - start_min).rem_euclid(24 * 60);
        }
    }
    total
}

struct DoctorAccountRow {
    id: Uuid,
    display_name: String,
    active: bool,
}

impl<'r> FromRow<'r, PgRow> for DoctorAccountRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            display_name: row.try_get("display_name")?,
            active: row.try_get("active")?,
        })
    }
}

struct StaffShiftRow {
    user_id: Uuid,
    shift: Json<Value>,
}

impl<'r> FromRow<'r, PgRow> for StaffShiftRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            user_id: row.try_get("user_id")?,
            shift: row.try_get("shift")?,
        })
    }
}

struct DoctorLoadRow {
    doctor_id: Option<Uuid>,
    booked_count: i64,
    booked_minutes: i64,
}

impl<'r> FromRow<'r, PgRow> for DoctorLoadRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            doctor_id: row.try_get("doctor_id")?,
            booked_count: row.try_get("booked_count")?,
            booked_minutes: row.try_get("booked_minutes")?,
        })
    }
}

struct RoomRow {
    id: Uuid,
    name: String,
    capacity: i32,
    active: bool,
    version: i32,
}

impl<'r> FromRow<'r, PgRow> for RoomRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            capacity: row.try_get("capacity")?,
            active: row.try_get("active")?,
            version: row.try_get("version")?,
        })
    }
}

struct RoomBlockRow {
    id: Uuid,
    room_id: Uuid,
    day: NaiveDate,
    starts_at: NaiveTime,
    ends_at: NaiveTime,
    reason: String,
    created_by: Option<Uuid>,
}

impl<'r> FromRow<'r, PgRow> for RoomBlockRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            room_id: row.try_get("room_id")?,
            day: row.try_get("day")?,
            starts_at: row.try_get("starts_at")?,
            ends_at: row.try_get("ends_at")?,
            reason: row.try_get("reason")?,
            created_by: row.try_get("created_by")?,
        })
    }
}

struct HeldAppointmentRow {
    id: Uuid,
    starts_at: DateTime<Utc>,
    duration_min: i32,
}

impl<'r> FromRow<'r, PgRow> for HeldAppointmentRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            starts_at: row.try_get("starts_at")?,
            duration_min: row.try_get("duration_min")?,
        })
    }
}

struct RoomBlockDeleteRow {
    room_id: Uuid,
    day: NaiveDate,
}

impl<'r> FromRow<'r, PgRow> for RoomBlockDeleteRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            room_id: row.try_get("room_id")?,
            day: row.try_get("day")?,
        })
    }
}

fn room_out(row: &RoomRow) -> RoomOut {
    RoomOut {
        id: row.id,
        name: row.name.clone(),
        capacity: row.capacity,
        active: row.active,
        version: row.version,
    }
}

fn block_out(row: &RoomBlockRow) -> RoomBlockOut {
    RoomBlockOut {
        id: row.id,
        room_id: row.room_id,
        day: row.day,
        start: format_hhmm(row.starts_at),
        end: format_hhmm(row.ends_at),
        reason: row.reason.clone(),
        created_by: row.created_by,
    }
}

fn day_window_utc(day: NaiveDate) -> (DateTime<Utc>, DateTime<Utc>) {
    let start = VN_TZ
        .from_local_datetime(
            &day.and_hms_opt(0, 0, 0)
                .expect("midnight is always a valid local time"),
        )
        .single()
        .expect("fixed +07:00 offset is unambiguous")
        .with_timezone(&Utc);
    (start, start + Duration::days(1))
}

async fn load_room_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    room_id: Uuid,
) -> DomainResult<RoomRow> {
    let row: Option<RoomRow> = sqlx::query_as(
        r#"
        SELECT id, name, capacity, active, version
        FROM clinic.room
        WHERE id = $1
          AND clinic_id = $2
        LIMIT 1
        "#,
    )
    .bind(room_id)
    .bind(ctx.clinic_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    row.ok_or_else(|| not_found("phòng"))
}

fn validate_room_name(name: &str) -> DomainResult<()> {
    let len = name.chars().count();
    if len == 0 || len > MAX_ROOM_NAME_CHARS {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    Ok(())
}

fn validate_room_capacity(capacity: i32) -> DomainResult<()> {
    if !(MIN_ROOM_CAPACITY..=MAX_ROOM_CAPACITY).contains(&capacity) {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    Ok(())
}

/// List doctors (with shifts & day load), rooms, and room blocks (`GET /resources`).
pub async fn list_resources(
    db: &ClinicDb,
    ctx: &ActionContext,
    day: Option<NaiveDate>,
) -> DomainResult<ResourcesOut> {
    require_any(ctx, READ_PERMISSIONS)?;

    let chosen = day.unwrap_or_else(today_vn);
    let (start_utc, end_utc) = day_window_utc(chosen);

    let mut tx = db.begin().await?;
    let doctors: Vec<DoctorAccountRow> = sqlx::query_as(
        r#"
        SELECT id, display_name, active
        FROM clinic.user_account
        WHERE clinic_id = $1
          AND role = 'doctor'
        ORDER BY display_name ASC, id ASC
        "#,
    )
    .bind(ctx.clinic_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let doctor_ids: Vec<Uuid> = doctors.iter().map(|d| d.id).collect();
    let mut shifts: HashMap<Uuid, Value> = HashMap::new();
    let mut load: HashMap<Uuid, (i64, i32)> = HashMap::new();

    if !doctor_ids.is_empty() {
        let shift_rows: Vec<StaffShiftRow> = sqlx::query_as(
            r#"
            SELECT user_id, shift
            FROM clinic.staff_profiles
            WHERE clinic_id = $1
              AND user_id = ANY($2)
            "#,
        )
        .bind(ctx.clinic_id)
        .bind(&doctor_ids)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_db_err)?;

        for row in shift_rows {
            shifts.insert(row.user_id, row.shift.0);
        }

        let load_rows: Vec<DoctorLoadRow> = sqlx::query_as(
            r#"
            SELECT
                doctor_id,
                COUNT(*)::bigint AS booked_count,
                COALESCE(SUM(duration_min), 0)::bigint AS booked_minutes
            FROM clinic.appointment
            WHERE clinic_id = $1
              AND doctor_id = ANY($2)
              AND starts_at >= $3
              AND starts_at < $4
              AND NOT (status = ANY($5))
            GROUP BY doctor_id
            "#,
        )
        .bind(ctx.clinic_id)
        .bind(&doctor_ids)
        .bind(start_utc)
        .bind(end_utc)
        .bind(&FREE_APPOINTMENT_STATUSES[..])
        .fetch_all(&mut *tx)
        .await
        .map_err(map_db_err)?;

        for row in load_rows {
            if let Some(did) = row.doctor_id {
                let mins = i32::try_from(row.booked_minutes.max(0)).unwrap_or(i32::MAX);
                load.insert(did, (row.booked_count, mins));
            }
        }
    }

    let rooms: Vec<RoomRow> = sqlx::query_as(
        r#"
        SELECT id, name, capacity, active, version
        FROM clinic.room
        WHERE clinic_id = $1
        ORDER BY name ASC, id ASC
        "#,
    )
    .bind(ctx.clinic_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let blocks: Vec<RoomBlockRow> = sqlx::query_as(
        r#"
        SELECT id, room_id, day, starts_at, ends_at, reason, created_by
        FROM clinic.room_block
        WHERE clinic_id = $1
          AND day >= $2
        ORDER BY day ASC, starts_at ASC, id ASC
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(chosen)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    tx.commit().await.map_err(map_db_err)?;

    let doctor_rows = doctors
        .into_iter()
        .map(|d| {
            let has_shift = shifts.contains_key(&d.id);
            let intervals = shift_for(shifts.get(&d.id), chosen);
            let shift_mins = shift_minutes(&intervals);
            let (booked_count, booked_minutes) = load.get(&d.id).copied().unwrap_or((0, 0));
            DoctorResourceOut {
                user_id: d.id,
                name: d.display_name,
                active: d.active,
                has_shift,
                shift: intervals,
                shift_minutes: shift_mins,
                booked_count,
                booked_minutes,
            }
        })
        .collect();

    Ok(ResourcesOut {
        day: chosen,
        doctors: doctor_rows,
        rooms: rooms.iter().map(room_out).collect(),
        blocks: blocks.iter().map(block_out).collect(),
    })
}

/// Create a treatment room (`POST /rooms`).
pub async fn create_room(
    db: &ClinicDb,
    ctx: &ActionContext,
    payload: RoomCreate,
) -> DomainResult<RoomOut> {
    require(ctx, Permission::AdminRules)?;
    validate_room_name(&payload.name)?;
    validate_room_capacity(payload.capacity)?;

    let mut tx = db.begin().await?;
    let inserted: Result<RoomRow, sqlx::Error> = sqlx::query_as(
        r#"
        INSERT INTO clinic.room (clinic_id, name, capacity)
        VALUES ($1, $2, $3)
        RETURNING id, name, capacity, active, version
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(&payload.name)
    .bind(payload.capacity)
    .fetch_one(&mut *tx)
    .await;

    let row = match inserted {
        Ok(r) => r,
        Err(err) if is_unique_violation(&err) => {
            return Err(DomainError::validation_failed("Tên phòng đã tồn tại."));
        }
        Err(err) => return Err(map_db_err(err)),
    };

    let mut details = JsonObject::new();
    details.insert("capacity".to_string(), json!(row.capacity));
    audit::record(
        &mut tx,
        ctx,
        "room.create",
        "room",
        Some(&row.id.to_string()),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    Ok(room_out(&row))
}

/// Update a treatment room (`PATCH /rooms/:room_id`).
pub async fn update_room(
    db: &ClinicDb,
    ctx: &ActionContext,
    room_id: Uuid,
    payload: RoomUpdate,
) -> DomainResult<RoomOut> {
    require(ctx, Permission::AdminRules)?;
    if let Some(ref name) = payload.name {
        validate_room_name(name)?;
    }
    if let Some(capacity) = payload.capacity {
        validate_room_capacity(capacity)?;
    }

    let mut tx = db.begin().await?;
    let row = load_room_tx(&mut tx, ctx, room_id).await?;
    check_version(row.version, payload.version)?;

    let mut next_name = row.name.clone();
    let mut next_capacity = row.capacity;
    let mut next_active = row.active;
    let mut changed: Vec<&'static str> = Vec::new();

    if let Some(ref name) = payload.name {
        if name != &row.name {
            next_name = name.clone();
            changed.push("name");
        }
    }
    if let Some(capacity) = payload.capacity {
        if capacity != row.capacity {
            next_capacity = capacity;
            changed.push("capacity");
        }
    }
    if let Some(active) = payload.active {
        if active != row.active {
            next_active = active;
            changed.push("active");
        }
    }

    if changed.is_empty() {
        tx.commit().await.map_err(map_db_err)?;
        return Ok(room_out(&row));
    }

    let maybe_updated: Result<Option<RoomRow>, sqlx::Error> = sqlx::query_as(
        r#"
        UPDATE clinic.room
        SET name = $1,
            capacity = $2,
            active = $3,
            version = version + 1
        WHERE id = $4
          AND clinic_id = $5
          AND version = $6
        RETURNING id, name, capacity, active, version
        "#,
    )
    .bind(&next_name)
    .bind(next_capacity)
    .bind(next_active)
    .bind(row.id)
    .bind(ctx.clinic_id)
    .bind(row.version)
    .fetch_optional(&mut *tx)
    .await;

    let updated = match maybe_updated {
        Ok(Some(r)) => r,
        Ok(None) => return Err(version_conflict()),
        Err(err) if is_unique_violation(&err) => {
            return Err(DomainError::validation_failed("Tên phòng đã tồn tại."));
        }
        Err(err) => return Err(map_db_err(err)),
    };

    let mut details = JsonObject::new();
    details.insert("changed_fields".to_string(), json!(changed));
    audit::record(
        &mut tx,
        ctx,
        "room.update",
        "room",
        Some(&updated.id.to_string()),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    Ok(room_out(&updated))
}

/// Block a room for a window within `08:00-18:00` (`POST /room-blocks`).
pub async fn add_block(
    db: &ClinicDb,
    ctx: &ActionContext,
    payload: RoomBlockCreate,
) -> DomainResult<RoomBlockOut> {
    require(ctx, Permission::AdminRules)?;

    let reason_len = payload.reason.chars().count();
    if reason_len == 0 || reason_len > MAX_BLOCK_REASON_CHARS {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    let (Some(start_time), Some(end_time)) = (
        parse_hhmm_time(&payload.start),
        parse_hhmm_time(&payload.end),
    ) else {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    };

    if !(block_from() <= start_time && start_time < end_time && end_time <= block_to()) {
        return Err(DomainError::validation_failed(
            "Khoảng khóa phải hợp lệ trong 08:00–18:00 và có lý do.",
        ));
    }

    let start_min = (start_time.hour() * 60 + start_time.minute()) as i32;
    let end_min = (end_time.hour() * 60 + end_time.minute()) as i32;

    let mut tx = db.begin().await?;
    load_room_tx(&mut tx, ctx, payload.room_id).await?;

    let (day_start_utc, day_end_utc) = day_window_utc(payload.day);
    let held: Vec<HeldAppointmentRow> = sqlx::query_as(
        r#"
        SELECT id, starts_at, duration_min
        FROM clinic.appointment
        WHERE clinic_id = $1
          AND room_id = $2
          AND NOT (status = ANY($3))
          AND starts_at >= $4
          AND starts_at < $5
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(payload.room_id)
    .bind(&FREE_APPOINTMENT_STATUSES[..])
    .bind(day_start_utc)
    .bind(day_end_utc)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    for held_row in &held {
        let begin = to_vn(held_row.starts_at);
        let first = (begin.hour() * 60 + begin.minute()) as i32;
        if first < end_min && first + held_row.duration_min > start_min {
            let mut details = JsonObject::new();
            details.insert("conflict".to_string(), json!("room"));
            details.insert(
                "with_appointment_id".to_string(),
                json!(held_row.id.to_string()),
            );
            return Err(DomainError::with_details(
                ErrorCode::AppointmentConflict,
                "Có lịch hẹn trong khoảng này. Hãy dời lịch trước khi khóa phòng.",
                details,
            ));
        }
    }

    let row: RoomBlockRow = sqlx::query_as(
        r#"
        INSERT INTO clinic.room_block (
            clinic_id, room_id, day, starts_at, ends_at, reason, created_by
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        RETURNING id, room_id, day, starts_at, ends_at, reason, created_by
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(payload.room_id)
    .bind(payload.day)
    .bind(start_time)
    .bind(end_time)
    .bind(&payload.reason)
    .bind(ctx.actor_user_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let mut details = JsonObject::new();
    details.insert("room_id".to_string(), json!(row.room_id.to_string()));
    details.insert(
        "day".to_string(),
        json!(row.day.format("%Y-%m-%d").to_string()),
    );
    details.insert("start".to_string(), json!(&payload.start));
    details.insert("end".to_string(), json!(&payload.end));
    audit::record(
        &mut tx,
        ctx,
        "room_block.create",
        "room_block",
        Some(&row.id.to_string()),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    Ok(block_out(&row))
}

/// Remove a room block (`DELETE /room-blocks/:block_id`).
pub async fn remove_block(
    db: &ClinicDb,
    ctx: &ActionContext,
    block_id: Uuid,
) -> DomainResult<()> {
    require(ctx, Permission::AdminRules)?;

    let mut tx = db.begin().await?;
    let row: Option<RoomBlockDeleteRow> = sqlx::query_as(
        r#"
        SELECT room_id, day
        FROM clinic.room_block
        WHERE id = $1
          AND clinic_id = $2
        LIMIT 1
        "#,
    )
    .bind(block_id)
    .bind(ctx.clinic_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let row = row.ok_or_else(|| not_found("khoảng khóa phòng"))?;

    sqlx::query(
        r#"
        DELETE FROM clinic.room_block
        WHERE id = $1
          AND clinic_id = $2
        "#,
    )
    .bind(block_id)
    .bind(ctx.clinic_id)
    .execute(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let mut details = JsonObject::new();
    details.insert("room_id".to_string(), json!(row.room_id.to_string()));
    details.insert(
        "day".to_string(),
        json!(row.day.format("%Y-%m-%d").to_string()),
    );
    audit::record(
        &mut tx,
        ctx,
        "room_block.delete",
        "room_block",
        Some(&block_id.to_string()),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    Ok(())
}
