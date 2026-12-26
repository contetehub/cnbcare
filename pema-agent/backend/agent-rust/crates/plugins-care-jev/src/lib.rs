//! Care plugins of the business agent:
//!
//! * [`FollowUpPlugin`] (`"follow_up"`): writes once more, at the right time, to a customer whose
//!   one-to-one chat went quiet, or leaves them alone. It declares the case `follow_up` that the
//!   agent's case engine runs; the limits are pure code ([`follow_up::rules`]).
//! * [`JevPlugin`] (`"jev"`): Jev (TypeSafe), a small model that answers typed yes/no, choice and
//!   score questions with probabilities, offered to other plugins as the `judge` service.

pub mod follow_up;
pub mod jev;
pub mod text;

pub use follow_up::{
    follow_up_case, FollowUpCase, FollowUpObserver, FollowUpPlugin, FollowUpSettings, FollowUps,
    EVENT as FOLLOW_UP_EVENT, KIND as FOLLOW_UP_KIND,
};
pub use jev::{
    jev_routes, JevClient, JevPlugin, JevRuntime, JudgeSettings, Meter, SharedJudge, UsageDay,
    DEFAULT_DAILY_TOKENS, DEFAULT_MODEL, ENDPOINT as JEV_ENDPOINT, KEEP_DAYS, MAX_DAILY_TOKENS,
    USD_PER_INPUT_TOKEN,
};
