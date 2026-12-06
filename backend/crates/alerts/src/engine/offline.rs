//! Offline rule state machine.

use aqm_model::{Rule, RuleKind, RuleState, Step, ONLINE_WINDOW_S};

use super::{fire_scheduled, gap_start, resolve_scheduled};
use crate::text;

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
