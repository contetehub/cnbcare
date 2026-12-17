//! Appointments & clinic schedule board feature crate (`crm-feat-appointments`).
//!
//! 1:1 Rust port of `pema/clinic/actions/appointments.py` and `pema/api/routers/appointments.py`.
//! Exposes reusable transactional helpers (`validate_and_check_tx`, `book_in_tx`, `transition_tx`,
//! `transition`, `announce`) for `crm-feat-agent-gateway` and CRM task resolution.

pub mod actions;
pub mod router;

pub use actions::{
    acquire_booking_locks_tx, announce, book_in_tx, cancel_appointment, check_in_appointment,
    complete_appointment, confirm_appointment, create_appointment, find_free_slot, get_appointment,
    list_appointments, list_schedule, miss_appointment, own_only, start_appointment, transition,
    transition_tx, update_appointment, validate_and_check_tx, AppointmentRow,
    ListAppointmentsFilter, DOCTOR_ROLES, FREE_STATUSES_STR, MAX_DURATION_MIN, OPEN_TASK_STATUSES,
    SCHEDULE_LIMIT, SLOT_STEP_MIN,
};
pub use router::{router, FreeSlotQuery, ListAppointmentsQuery, ScheduleQuery};
