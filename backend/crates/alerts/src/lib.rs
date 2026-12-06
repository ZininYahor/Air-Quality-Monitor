//! Alert rules: the state machine, rule validation and notification text.
//!
//! Every function is pure: no clock, no IO. Times are Unix seconds.
//!
//! - [`step_threshold`] runs on every packet, once per applicable threshold rule.
//! - [`step_offline`] and [`step_missing`] run on the 5-minute schedule.
//! - A [`aqm_model::Step`] with `state: None` means "write nothing"; a state is returned
//!   only on a real transition. No `alert_state` row is the same as `ok`.
//! - A rule produces exactly two events per incident: `fired` when it starts
//!   firing and `resolved` when it is back to `ok`. Each event carries its full
//!   title, message and priority, so a retry needs nothing else.
//!
//! What `RuleState.value` and `NewEvent.value` hold:
//! - `threshold`: the metric value at the transition.
//! - `offline`: seconds since the last packet (`now - last_seen`) when firing;
//!   the length of the silence when back to `ok`.
//! - `missing`: seconds since the newest sample with the metric when firing
//!   (`None` if there is none); the length of the gap when back to `ok`.

mod engine;
mod text;
mod validate;

#[cfg(test)]
mod tests;

pub use engine::{applies, pushover_message, step_missing, step_offline, step_threshold};
pub use validate::{
    validate, MAX_HOLD_S, MAX_MISSING_HOLD_S, MIN_SCHEDULED_HOLD_S, RULE_TITLE_MAX_CHARS,
};

/// Appended to the rule title in the `resolved` notification.
pub const RESOLVED_SUFFIX: &str = ": прошло";

/// Pushover's limit for `title`, in characters.
pub const PUSHOVER_TITLE_MAX_CHARS: usize = 250;

/// Pushover's limit for `message`, in characters.
pub const PUSHOVER_MESSAGE_MAX_CHARS: usize = 1024;
