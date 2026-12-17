//! Scheduling rules: working hours, double-booking conflict checks (patient, doctor, room,
//! room blocks), and the appointment / reception status transition matrix.
//!
//! 1:1 port of `pema/clinic/domain/appointments.py`. Pure logic with no database code;
//! conflict messages never include patient or doctor names.

use chrono::{DateTime, Duration, FixedOffset, NaiveDate, NaiveTime, Timelike};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::error::{DomainError, DomainResult};

/// Clinic fixed timezone offset: Vietnam UTC+07:00 (no DST).
pub const VN_OFFSET_SECS: i32 = 7 * 3600;

pub const MIN_DURATION_MIN: i64 = 5;
pub const MAX_DURATION_MIN: i64 = 480;

/// Fixed +07:00 offset (`pema_contracts.common.VN_TZ`).
pub fn vn_offset() -> FixedOffset {
    FixedOffset::east_opt(VN_OFFSET_SECS).expect("valid +07:00 offset")
}

/// Convert an aware timestamp to Vietnam +07:00 wall-clock time.
pub fn to_vn(value: DateTime<FixedOffset>) -> DateTime<FixedOffset> {
    value.with_timezone(&vn_offset())
}

/// Working hours opening time: 08:00.
pub fn work_start() -> NaiveTime {
    NaiveTime::from_hms_opt(8, 0, 0).expect("valid 08:00")
}

/// Working hours closing time: 18:00.
pub fn work_end() -> NaiveTime {
    NaiveTime::from_hms_opt(18, 0, 0).expect("valid 18:00")
}

/// Lunch break start: 12:00.
pub fn break_start() -> NaiveTime {
    NaiveTime::from_hms_opt(12, 0, 0).expect("valid 12:00")
}

/// Lunch break end: 13:00.
pub fn break_end() -> NaiveTime {
    NaiveTime::from_hms_opt(13, 0, 0).expect("valid 13:00")
}

/// Appointment lifecycle states (mirrors `pema_contracts.appointments.AppointmentStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppointmentStatus {
    Booked,
    Confirmed,
    Arrived,
    InProgress,
    Completed,
    Cancelled,
    Missed,
}

impl AppointmentStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Booked => "booked",
            Self::Confirmed => "confirmed",
            Self::Arrived => "arrived",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Missed => "missed",
        }
    }

    /// True when this status no longer holds a slot (`cancelled` or `missed`).
    pub fn is_free(self) -> bool {
        FREE_STATUSES.contains(&self)
    }
}

/// JS `active`: a cancelled or missed appointment no longer occupies its slot.
pub const FREE_STATUSES: [AppointmentStatus; 2] = [
    AppointmentStatus::Cancelled,
    AppointmentStatus::Missed,
];

/// JS `setStatus(id, 'confirmed')`: the desk phoned the patient and they said yes.
pub const CONFIRM_FROM: [AppointmentStatus; 1] = [AppointmentStatus::Booked];

pub const CHECK_IN_FROM: [AppointmentStatus; 2] = [
    AppointmentStatus::Booked,
    AppointmentStatus::Confirmed,
];

pub const START_FROM: [AppointmentStatus; 1] = [AppointmentStatus::Arrived];

pub const COMPLETE_FROM: [AppointmentStatus; 1] = [AppointmentStatus::InProgress];

pub const MISS_FROM: [AppointmentStatus; 2] = [
    AppointmentStatus::Booked,
    AppointmentStatus::Confirmed,
];

pub const CANCEL_FROM: [AppointmentStatus; 3] = [
    AppointmentStatus::Booked,
    AppointmentStatus::Confirmed,
    AppointmentStatus::Arrived,
];

/// JS: `Lich da huy/vang hen; hay tao lich moi`. A started or finished visit is not rescheduled.
pub const EDIT_FROM: [AppointmentStatus; 2] = [
    AppointmentStatus::Booked,
    AppointmentStatus::Confirmed,
];

pub const INVALID_TRANSITION_MESSAGE: &str =
    "Trạng thái lịch hiện tại không cho phép thao tác này.";
pub const REASON_REQUIRED_MESSAGE: &str = "Cần lý do cho thao tác này.";

/// Reception / scheduling operations governed by the status transition matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppointmentAction {
    Confirm,
    CheckIn,
    Start,
    Complete,
    Miss,
    Cancel,
    Edit,
}

/// Return the allowed source statuses for an appointment action.
pub const fn allowed_from(action: AppointmentAction) -> &'static [AppointmentStatus] {
    match action {
        AppointmentAction::Confirm => &CONFIRM_FROM,
        AppointmentAction::CheckIn => &CHECK_IN_FROM,
        AppointmentAction::Start => &START_FROM,
        AppointmentAction::Complete => &COMPLETE_FROM,
        AppointmentAction::Miss => &MISS_FROM,
        AppointmentAction::Cancel => &CANCEL_FROM,
        AppointmentAction::Edit => &EDIT_FROM,
    }
}

/// Return the destination status for a state-changing action (`None` for `Edit`).
pub const fn target_status(action: AppointmentAction) -> Option<AppointmentStatus> {
    match action {
        AppointmentAction::Confirm => Some(AppointmentStatus::Confirmed),
        AppointmentAction::CheckIn => Some(AppointmentStatus::Arrived),
        AppointmentAction::Start => Some(AppointmentStatus::InProgress),
        AppointmentAction::Complete => Some(AppointmentStatus::Completed),
        AppointmentAction::Miss => Some(AppointmentStatus::Missed),
        AppointmentAction::Cancel => Some(AppointmentStatus::Cancelled),
        AppointmentAction::Edit => None,
    }
}

/// True when `from -> to` is an allowed transition in the appointment / reception state machine.
pub fn can_transition(from: AppointmentStatus, to: AppointmentStatus) -> bool {
    match to {
        AppointmentStatus::Confirmed => CONFIRM_FROM.contains(&from),
        AppointmentStatus::Arrived => CHECK_IN_FROM.contains(&from),
        AppointmentStatus::InProgress => START_FROM.contains(&from),
        AppointmentStatus::Completed => COMPLETE_FROM.contains(&from),
        AppointmentStatus::Missed => MISS_FROM.contains(&from),
        AppointmentStatus::Cancelled => CANCEL_FROM.contains(&from),
        AppointmentStatus::Booked => false,
    }
}

/// True when an appointment in `status` may still be edited / rescheduled.
pub fn can_edit(status: AppointmentStatus) -> bool {
    EDIT_FROM.contains(&status)
}

/// Validate a status transition `from -> to`, returning `DomainErrorCode::InvalidState` if forbidden.
pub fn validate_transition(from: AppointmentStatus, to: AppointmentStatus) -> DomainResult<()> {
    if !can_transition(from, to) {
        return Err(DomainError::invalid_state(INVALID_TRANSITION_MESSAGE));
    }
    Ok(())
}

/// Validate an appointment action and optional reason, returning the next status (`None` for `Edit`).
pub fn validate_action(
    from: AppointmentStatus,
    action: AppointmentAction,
    reason: Option<&str>,
) -> DomainResult<Option<AppointmentStatus>> {
    if !allowed_from(action).contains(&from) {
        return Err(DomainError::invalid_state(INVALID_TRANSITION_MESSAGE));
    }
    if action == AppointmentAction::Cancel && reason.unwrap_or("").trim().is_empty() {
        return Err(DomainError::validation(REASON_REQUIRED_MESSAGE));
    }
    Ok(target_status(action))
}

/// What the double-booking check needs about one appointment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slot {
    pub patient_id: Uuid,
    pub doctor_id: Option<Uuid>,
    pub starts_at: DateTime<FixedOffset>,
    pub duration_min: i64,
    pub appointment_id: Option<Uuid>,
    pub status: AppointmentStatus,
}

impl Slot {
    pub fn ends_at(&self) -> DateTime<FixedOffset> {
        self.starts_at + Duration::minutes(self.duration_min)
    }
}

/// Which party collided in a slot double-booking check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    Patient,
    Doctor,
}

impl ConflictKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Patient => "patient",
            Self::Doctor => "doctor",
        }
    }
}

/// Which rule the candidate broke (`doctor` or `patient`) and the slot it collides with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict {
    pub kind: ConflictKind,
    pub with_appointment_id: Option<Uuid>,
    pub with_starts_at: DateTime<FixedOffset>,
}

/// JS `validate`: valid date and time, not before today, inside the clinic's 08:00–18:00 shift
/// and outside the 12:00–13:00 break. When `require_future` is true (e.g. agent proposals),
/// `starts_at` must also be strictly greater than `now`.
pub fn validate_slot(
    starts_at: DateTime<FixedOffset>,
    duration_min: i64,
    now: DateTime<FixedOffset>,
    require_future: bool,
) -> DomainResult<()> {
    if !(MIN_DURATION_MIN..=MAX_DURATION_MIN).contains(&duration_min) {
        return Err(DomainError::validation("Thời lượng không hợp lệ."));
    }
    let start = to_vn(starts_at);
    let end = start + Duration::minutes(duration_min);
    if start.date_naive() < to_vn(now).date_naive() || (require_future && starts_at <= now) {
        return Err(DomainError::validation(
            "Ngày giờ hẹn phải từ hiện tại trở đi.",
        ));
    }
    if end.date_naive() != start.date_naive() {
        return Err(DomainError::validation(
            "Lịch hẹn không được kéo dài sang ngày khác.",
        ));
    }
    if start.time() < work_start() || end.time() > work_end() {
        return Err(DomainError::validation(
            "Ngoài ca làm việc 08:00–18:00 của phòng khám.",
        ));
    }
    if start.time() < break_end() && end.time() > break_start() {
        return Err(DomainError::validation("Trùng giờ nghỉ 12:00–13:00."));
    }
    Ok(())
}

/// True when two time intervals `[a.starts_at, a.ends_at)` and `[b.starts_at, b.ends_at)` overlap.
pub fn overlaps(a: &Slot, b: &Slot) -> bool {
    a.starts_at < b.ends_at() && a.ends_at() > b.starts_at
}

/// JS `validate`: `Trung benh nhan` / `Trung bac si` against every active appointment of the same
/// time. The candidate's own row (reschedule) is skipped.
pub fn find_conflict(candidate: &Slot, existing: &[Slot]) -> Option<Conflict> {
    for other in existing {
        if other.status.is_free() {
            continue;
        }
        if candidate.appointment_id.is_some() && other.appointment_id == candidate.appointment_id {
            continue;
        }
        if !overlaps(candidate, other) {
            continue;
        }
        if other.patient_id == candidate.patient_id {
            return Some(Conflict {
                kind: ConflictKind::Patient,
                with_appointment_id: other.appointment_id,
                with_starts_at: other.starts_at,
            });
        }
        if candidate.doctor_id.is_some() && other.doctor_id == candidate.doctor_id {
            return Some(Conflict {
                kind: ConflictKind::Doctor,
                with_appointment_id: other.appointment_id,
                with_starts_at: other.starts_at,
            });
        }
    }
    None
}

fn format_opt_uuid(id: Option<Uuid>) -> String {
    match id {
        Some(u) => u.to_string(),
        None => "None".to_string(),
    }
}

/// Build the `AppointmentConflict` error for a patient/doctor collision (PII-free).
pub fn conflict_error(conflict: &Conflict) -> DomainError {
    let who = match conflict.kind {
        ConflictKind::Patient => "bệnh nhân",
        ConflictKind::Doctor => "bác sĩ",
    };
    let local = to_vn(conflict.with_starts_at).format("%d/%m %H:%M");
    DomainError::appointment_conflict(
        format!("Trùng lịch của {who} lúc {local}."),
        json!({
            "conflict": conflict.kind.as_str(),
            "with_appointment_id": format_opt_uuid(conflict.with_appointment_id),
        }),
    )
}

/// What the room check needs about one appointment that holds a room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomSlot {
    pub starts_at: DateTime<FixedOffset>,
    pub duration_min: i64,
    pub appointment_id: Option<Uuid>,
    pub status: AppointmentStatus,
}

impl RoomSlot {
    pub fn ends_at(&self) -> DateTime<FixedOffset> {
        self.starts_at + Duration::minutes(self.duration_min)
    }
}

/// A `clinic.room_block` row: day and clock window in clinic time (+07:00) with its reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockWindow {
    pub day: NaiveDate,
    pub start: NaiveTime,
    pub end: NaiveTime,
    pub reason: String,
}

fn minutes_of(value: NaiveTime) -> i64 {
    i64::from(value.hour()) * 60 + i64::from(value.minute())
}

/// JS `validate`: `Trung thoi gian khoa`: first block of the same day whose window overlaps
/// `[start, start + duration)`.
pub fn find_block<'a>(
    starts_at: DateTime<FixedOffset>,
    duration_min: i64,
    blocks: &'a [BlockWindow],
) -> Option<&'a BlockWindow> {
    let begin = to_vn(starts_at);
    let first = i64::from(begin.hour()) * 60 + i64::from(begin.minute());
    let last = first + duration_min;
    let day = begin.date_naive();
    blocks.iter().find(|block| {
        block.day == day && first < minutes_of(block.end) && last > minutes_of(block.start)
    })
}

/// JS `validate`: `Phong dang ban`: first active appointment of the same room overlapping the window.
/// The visit being moved (`exclude`) is skipped.
pub fn find_room_busy<'a>(
    starts_at: DateTime<FixedOffset>,
    duration_min: i64,
    others: &'a [RoomSlot],
    exclude: Option<Uuid>,
) -> Option<&'a RoomSlot> {
    let end = starts_at + Duration::minutes(duration_min);
    others.iter().find(|other| {
        if other.status.is_free() {
            return false;
        }
        if exclude.is_some() && other.appointment_id == exclude {
            return false;
        }
        starts_at < other.ends_at() && end > other.starts_at
    })
}

/// Build the `AppointmentConflict` error for a blocked room window.
pub fn block_error(block: &BlockWindow) -> DomainError {
    DomainError::appointment_conflict(
        format!("Trùng thời gian khóa: {}", block.reason),
        json!({ "conflict": "room_block" }),
    )
}

/// Build the `AppointmentConflict` error for a room already occupied by another appointment.
pub fn room_busy_error(other: &RoomSlot) -> DomainError {
    let local = to_vn(other.starts_at).format("%H:%M");
    DomainError::appointment_conflict(
        format!("Phòng đang bận hoặc đang chuẩn bị sau lịch {local}."),
        json!({
            "conflict": "room",
            "with_appointment_id": format_opt_uuid(other.appointment_id),
        }),
    )
}
