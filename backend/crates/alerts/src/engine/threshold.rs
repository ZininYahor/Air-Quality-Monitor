//! Threshold rule state machine.

use aqm_model::{AlertState, EventKind, Op, Rule, RuleKind, RuleState, Step};

use super::{event, transition};
use crate::text;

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
