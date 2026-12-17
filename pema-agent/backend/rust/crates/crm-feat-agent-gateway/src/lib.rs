//! External agent gateway feature crate (`crm-feat-agent-gateway`).
//!
//! 1:1 Rust port of `pema/clinic/actions/agent_gateway.py` and `pema/api/routers/agent_gateway.py`
//! enforcing boundary invariants L1–L5 (`.claude/rules/agent-crm-boundary.md`).

pub mod actions;
pub mod router;

pub use actions::{
    book, cancel, confirm, free_slots, my_appointments, reminders, reschedule, save_contact,
    ACTIVE_STATUSES, CODE_RETRIES, MAX_DAYS, MAX_LISTED, MAX_MOVES, MAX_RECENT, MAX_REMINDERS,
    MAX_UPCOMING, MESSAGING_KIND, MIN_LEAD_MIN, RECENT_WINDOW_DAYS, SLOT_STEP_MIN,
};
pub use router::{
    router, router_with_gate, validate_channel, validate_external_id, FreeSlotsQuery,
    RemindersQuery,
};
