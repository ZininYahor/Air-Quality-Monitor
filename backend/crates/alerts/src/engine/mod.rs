//! Alert state machine: shared dispatch helpers, Pushover formatting and
//! transition primitives used by the per-kind rule engines.

mod missing;
mod offline;
mod threshold;

pub use missing::step_missing;
pub use offline::step_offline;
pub use threshold::step_threshold;

use aqm_model::{
    AlertState, EventKind, NewEvent, Priority, PushoverMessage, Rule, RuleState, Step,
};

use crate::{text, PUSHOVER_MESSAGE_MAX_CHARS, PUSHOVER_TITLE_MAX_CHARS, RESOLVED_SUFFIX};

/// The rule is evaluated for this device: it is enabled and either global or
/// bound to this device.
pub fn applies(rule: &Rule, device_id: i64) -> bool {
    rule.enabled && rule.device_id.is_none_or(|id| id == device_id)
}

/// The Pushover request fields for an event (`token` and `user` are added by
/// the caller). Title and message are cut to Pushover's limits by characters,
/// ending in "…" when cut; `timestamp` is the event time, not the send time.
pub fn pushover_message(event: &NewEvent) -> PushoverMessage {
    let title = text::truncate_chars(&event.title, PUSHOVER_TITLE_MAX_CHARS);
    // Pushover refuses an empty message.
    let message = if event.message.trim().is_empty() {
        &event.title
    } else {
        &event.message
    };
    PushoverMessage {
        title,
        message: text::truncate_chars(message, PUSHOVER_MESSAGE_MAX_CHARS),
        priority: event.priority.pushover(),
        timestamp: event.ts,
    }
}

// ---------------------------------------------------------------------------
// Shared transition helpers
// ---------------------------------------------------------------------------

pub(super) fn transition(
    state: AlertState,
    now: i64,
    value: Option<f64>,
    fired_at: Option<i64>,
) -> Step {
    Step {
        state: Some(RuleState {
            state,
            since: now,
            value,
            fired_at,
        }),
        event: None,
    }
}

pub(super) fn event(
    rule: &Rule,
    kind: EventKind,
    now: i64,
    value: Option<f64>,
    message: String,
) -> NewEvent {
    let (title, priority) = match kind {
        EventKind::Fired => (rule.title.clone(), rule.priority),
        EventKind::Resolved => (format!("{}{RESOLVED_SUFFIX}", rule.title), Priority::Quiet),
    };
    NewEvent {
        kind,
        ts: now,
        value,
        title,
        message,
        priority,
    }
}

pub(super) fn fire_scheduled(rule: &Rule, seconds: Option<i64>, now: i64, message: String) -> Step {
    let value = seconds.map(|s| s as f64);
    Step {
        state: Some(RuleState {
            state: AlertState::Firing,
            since: now,
            value,
            fired_at: Some(now),
        }),
        event: Some(event(rule, EventKind::Fired, now, value, message)),
    }
}

pub(super) fn resolve_scheduled(
    rule: &Rule,
    seconds: Option<i64>,
    now: i64,
    message: String,
) -> Step {
    let value = seconds.map(|s| s as f64);
    Step {
        state: Some(RuleState {
            state: AlertState::Ok,
            since: now,
            value,
            fired_at: None,
        }),
        event: Some(event(rule, EventKind::Resolved, now, value, message)),
    }
}

/// When the silence or gap began, for an `offline` or `missing` rule that is
/// firing: the firing state stores its age at `fired_at`. Without the age
/// (`metric_ts` was unknown) the gap is taken to have begun `hold_s` before
/// firing. `None` if the row has no `fired_at`.
pub(super) fn gap_start(prev: &RuleState, hold_s: i64) -> Option<i64> {
    let age = prev
        .value
        .filter(|v| v.is_finite())
        .map_or(hold_s, |v| v as i64);
    prev.fired_at.map(|fired_at| fired_at.saturating_sub(age))
}
