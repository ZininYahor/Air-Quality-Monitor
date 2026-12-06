//! Missing-metric rule state machine.

use aqm_model::{Rule, RuleKind, RuleState, Step, ONLINE_WINDOW_S};

use super::{fire_scheduled, gap_start, resolve_scheduled};
use crate::text;

/// One schedule run of a `missing` rule for one device.
///
/// - `first_seen`: `devices.first_seen` (server clock).
/// - `last_seen`: `devices.last_seen` (server clock).
/// - `last_ts`: `devices.last_ts`, the time of the newest sample (sample clock).
/// - `metric_ts`: time of the newest sample that has the rule's metric (sample
///   clock); `None` = no such sample in the lookback window, which counts as
///   missing only once the device has been known for longer than `hold_s` (so
///   a brand-new device whose SPS30 is still warming up does not false-fire).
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
    first_seen: i64,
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
    let missing = match metric_ts {
        Some(t) => last_ts.saturating_sub(t) > hold_s,
        None => now.saturating_sub(first_seen) > hold_s,
    };
    match (prev.filter(|p| p.state.is_active()), metric_ts) {
        (None, _) if missing => {
            // How long ago the metric was last seen; unknown = at least hold_s.
            // At least `last_ts - t`, so a device clock ahead of `now` never
            // shrinks the reported outage below the gap on the sample clock.
            let age =
                metric_ts.map(|t| now.saturating_sub(t).max(last_ts.saturating_sub(t)).max(0));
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
