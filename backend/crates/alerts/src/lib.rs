//! Alert rules: the state machine, rule validation and notification text.
//!
//! Every function is pure: no clock, no IO. Times are Unix seconds.
//!
//! - [`step_threshold`] runs on every packet, once per applicable threshold rule.
//! - [`step_offline`] and [`step_missing`] run on the 5-minute schedule.
//! - A [`Step`] with `state: None` means "write nothing"; a state is returned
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

mod text;
mod validate;

#[cfg(test)]
mod tests;

pub use validate::{
    validate, MAX_HOLD_S, MAX_MISSING_HOLD_S, MIN_SCHEDULED_HOLD_S, RULE_TITLE_MAX_CHARS,
};

use aqm_model::{
    AlertState, EventKind, NewEvent, Op, Priority, PushoverMessage, Rule, RuleKind, RuleState,
    Step, ONLINE_WINDOW_S,
};

/// Appended to the rule title in the `resolved` notification.
pub const RESOLVED_SUFFIX: &str = ": прошло";

/// Pushover's limit for `title`, in characters.
pub const PUSHOVER_TITLE_MAX_CHARS: usize = 250;

/// Pushover's limit for `message`, in characters.
pub const PUSHOVER_MESSAGE_MAX_CHARS: usize = 1024;

/// The rule is evaluated for this device: it is enabled and either global or
/// bound to this device.
pub fn applies(rule: &Rule, device_id: i64) -> bool {
    rule.enabled && rule.device_id.is_none_or(|id| id == device_id)
}

/// One packet against one `threshold` rule.
///
/// `value` is the rule's metric in this packet (`None` = not in the packet,
/// nothing changes); `now` is the sample time.
///
/// With `op = gt` the value is bad when `value > fire_at` and back to normal
/// when `value <= clear_at` (`clear_at` defaults to `fire_at`); `lt` mirrors it.
/// `ok → pending` when bad; `pending → firing` once it has stayed bad for
/// `hold_s`; `pending → ok` as soon as it is not bad; `firing → clearing` when
/// normal; `clearing → firing` when no longer normal; `clearing → ok` once it
/// has stayed normal for `hold_s`. With `hold_s = 0` pending and clearing are
/// skipped.
pub fn step_threshold(rule: &Rule, prev: Option<&RuleState>, value: Option<f64>, now: i64) -> Step {
    if rule.kind != RuleKind::Threshold || !rule.enabled {
        return Step::default();
    }
    let (Some(op), Some(fire_at)) = (rule.op, rule.fire_at) else {
        return Step::default();
    };
    let Some(v) = value.filter(|v| v.is_finite()) else {
        return Step::default();
    };
    let clear_at = rule.clear_at.unwrap_or(fire_at);
    let (bad, normal) = match op {
        Op::Gt => (v > fire_at, v <= clear_at),
        Op::Lt => (v < fire_at, v >= clear_at),
    };
    let hold_s = rule.hold_s.max(0);

    let Some(prev) = prev.filter(|p| p.state != AlertState::Ok) else {
        // ok, or no row yet.
        return match (bad, hold_s) {
            (false, _) => Step::default(),
            (true, 0) => fire_threshold(rule, v, now, None),
            (true, _) => transition(AlertState::Pending, now, Some(v), None),
        };
    };
    // A clock that went backwards does not count as time held.
    let held = now.saturating_sub(prev.since).max(0);
    match prev.state {
        AlertState::Pending if !bad => transition(AlertState::Ok, now, Some(v), None),
        AlertState::Pending if held >= hold_s => fire_threshold(rule, v, now, Some(held)),
        AlertState::Firing if normal && hold_s == 0 => resolve_threshold(rule, prev, v, now),
        AlertState::Firing if normal => {
            transition(AlertState::Clearing, now, Some(v), prev.fired_at)
        }
        AlertState::Clearing if !normal => {
            transition(AlertState::Firing, now, Some(v), prev.fired_at)
        }
        AlertState::Clearing if held >= hold_s => resolve_threshold(rule, prev, v, now),
        _ => Step::default(),
    }
}

/// One schedule run of an `offline` rule for one device.
///
/// `last_seen` is `devices.last_seen` and `now` the server time, both on the
/// server clock. Fires when there has been no packet for longer than `hold_s`;
/// resolves once the device is on line again (last packet at most
/// `ONLINE_WINDOW_S` old). No intermediate states.
///
/// Calling it on a packet with `last_seen = now` is also correct, and makes the
/// "back on line" notice immediate and its duration exact; on the schedule the
/// duration can be up to one schedule interval too long.
pub fn step_offline(rule: &Rule, prev: Option<&RuleState>, last_seen: i64, now: i64) -> Step {
    if rule.kind != RuleKind::Offline || !rule.enabled {
        return Step::default();
    }
    let silent_for = now.saturating_sub(last_seen).max(0);
    let hold_s = rule.hold_s.max(0);
    match prev.filter(|p| p.state.is_active()) {
        None if silent_for > hold_s => {
            let message = format!("Последний пакет {} назад", text::duration(silent_for));
            fire_scheduled(rule, Some(silent_for), now, message)
        }
        Some(prev) if silent_for <= hold_s.min(ONLINE_WINDOW_S) => {
            let silence =
                gap_start(prev, hold_s).map(|start| last_seen.saturating_sub(start).max(0));
            let message = match silence {
                Some(s) => format!("Снова на связи, молчал {}", text::duration(s)),
                None => "Снова на связи".to_owned(),
            };
            resolve_scheduled(rule, silence, now, message)
        }
        _ => Step::default(),
    }
}

/// One schedule run of a `missing` rule for one device.
///
/// - `last_seen`: `devices.last_seen` (server clock).
/// - `last_ts`: `devices.last_ts`, the time of the newest sample (sample clock).
/// - `metric_ts`: time of the newest sample that has the rule's metric (sample
///   clock); `None` = no such sample, which counts as missing. The search may
///   stop `hold_s` before `last_ts`: anything older is missing anyway.
/// - `now`: server time.
///
/// The gap is measured on the sample clock (`last_ts - metric_ts`), so a device
/// clock that is off by up to `MAX_CLOCK_SKEW_S` does not fire the rule. While
/// the device is off line (last packet older than `ONLINE_WINDOW_S`) nothing
/// changes: the `offline` rule speaks for a silent device. Fires when the gap
/// is longer than `hold_s`; resolves when it is back within `hold_s`.
pub fn step_missing(
    rule: &Rule,
    prev: Option<&RuleState>,
    last_seen: i64,
    last_ts: i64,
    metric_ts: Option<i64>,
    now: i64,
) -> Step {
    if rule.kind != RuleKind::Missing || !rule.enabled {
        return Step::default();
    }
    let Some(metric) = rule.metric.as_deref() else {
        return Step::default();
    };
    if now.saturating_sub(last_seen) > ONLINE_WINDOW_S {
        return Step::default();
    }
    let hold_s = rule.hold_s.max(0);
    let missing = metric_ts.is_none_or(|t| last_ts.saturating_sub(t) > hold_s);
    match (prev.filter(|p| p.state.is_active()), metric_ts) {
        (None, _) if missing => {
            // How long ago the metric was last seen; unknown = at least hold_s.
            // At least `last_ts - t`, so a device clock ahead of `now` never
            // shrinks the reported outage below the gap on the sample clock.
            let age = metric_ts.map(|t| now.saturating_sub(t).max(last_ts.saturating_sub(t)).max(0));
            let message = format!(
                "Метрики {metric} нет в пакетах уже {}",
                text::duration(age.unwrap_or(hold_s))
            );
            fire_scheduled(rule, age, now, message)
        }
        (Some(prev), Some(back_at)) if !missing => {
            let gap = gap_start(prev, hold_s).map(|start| back_at.saturating_sub(start).max(0));
            let message = match gap {
                Some(g) => format!(
                    "Метрика {metric} снова в пакетах, пропадала {}",
                    text::duration(g)
                ),
                None => format!("Метрика {metric} снова в пакетах"),
            };
            resolve_scheduled(rule, gap, now, message)
        }
        _ => Step::default(),
    }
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
// Transitions
// ---------------------------------------------------------------------------

fn transition(state: AlertState, now: i64, value: Option<f64>, fired_at: Option<i64>) -> Step {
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

fn event(rule: &Rule, kind: EventKind, now: i64, value: Option<f64>, message: String) -> NewEvent {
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

/// `held` = how long the value has been bad; `None` when it fired on the first
/// bad value (`hold_s = 0`), then the message is the value alone.
fn fire_threshold(rule: &Rule, v: f64, now: i64, held: Option<i64>) -> Step {
    let value = text::value_with_unit(rule.metric.as_deref(), v);
    let message = match held {
        Some(s) => format!("{value}, держится {}", text::duration(s)),
        None => value,
    };
    Step {
        state: Some(RuleState {
            state: AlertState::Firing,
            since: now,
            value: Some(v),
            fired_at: Some(now),
        }),
        event: Some(event(rule, EventKind::Fired, now, Some(v), message)),
    }
}

/// Back to `ok`; "длилось" is the time from the `fired` notification to this one.
fn resolve_threshold(rule: &Rule, prev: &RuleState, v: f64, now: i64) -> Step {
    let value = text::value_with_unit(rule.metric.as_deref(), v);
    let message = match prev.fired_at {
        Some(fired_at) => {
            format!(
                "Сейчас {value}, длилось {}",
                text::duration(now.saturating_sub(fired_at).max(0))
            )
        }
        None => format!("Сейчас {value}"),
    };
    Step {
        state: Some(RuleState {
            state: AlertState::Ok,
            since: now,
            value: Some(v),
            fired_at: None,
        }),
        event: Some(event(rule, EventKind::Resolved, now, Some(v), message)),
    }
}

fn fire_scheduled(rule: &Rule, seconds: Option<i64>, now: i64, message: String) -> Step {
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

fn resolve_scheduled(rule: &Rule, seconds: Option<i64>, now: i64, message: String) -> Step {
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
fn gap_start(prev: &RuleState, hold_s: i64) -> Option<i64> {
    let age = prev
        .value
        .filter(|v| v.is_finite())
        .map_or(hold_s, |v| v as i64);
    prev.fired_at.map(|fired_at| fired_at.saturating_sub(age))
}
