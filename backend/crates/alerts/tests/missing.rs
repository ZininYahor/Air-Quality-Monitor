//! `step_missing`: a device that is on line but stopped sending one metric.

mod common;

use aqm_alerts::step_missing;
use aqm_model::{AlertState, EventKind, NewEvent, Priority, Rule, RuleKind, RuleState, Step};
use common::*;

/// The `missing` rule of the scope: `pm2_5_mass`, `hold_s = 600`, loud.
fn rule600() -> Rule {
    Rule {
        priority: Priority::High,
        ..missing_rule()
    }
}

/// A schedule run at `NOW` for a device that was registered long ago (`T0`)
/// and sent its last packet 5 s ago.
const NOW: i64 = T0 + 10_000;
const FIRST_SEEN: i64 = T0;

/// `last_seen` is 5 s old, `last_ts` 60 s old (the sample clock is a little behind).
fn on_line(r: &Rule, prev: Option<&RuleState>, metric_ts: Option<i64>) -> Step {
    step_missing(r, prev, FIRST_SEEN, NOW - 5, NOW - 60, metric_ts, NOW)
}

/// A `missing` row as a run at `fired_now` leaves it: the metric was last seen
/// `age` seconds before.
fn fired_row(fired_now: i64, age: f64) -> RuleState {
    state(AlertState::Firing, fired_now, Some(age), Some(fired_now))
}

// ---------------------------------------------------------------------------
// Off line
// ---------------------------------------------------------------------------

#[test]
fn off_line_device_is_default_in_every_state() {
    let r = rule600();
    let last_seen = NOW - 151;
    let last_ts = last_seen;
    let scenarios = [
        ("never seen", None),
        ("long gone", Some(last_ts - 5000)),
        ("fresh", Some(last_ts)),
    ];
    for prev in all_states(NOW - 3000, NOW - 3000) {
        for (what, metric_ts) in scenarios {
            let got = step_missing(
                &r,
                prev.as_ref(),
                FIRST_SEEN,
                last_seen,
                last_ts,
                metric_ts,
                NOW,
            );
            assert_eq!(got, Step::default(), "{what} {prev:?}");
        }
    }
}

#[test]
fn on_line_window_is_150_seconds() {
    let r = rule600();
    // 150 s old: on line, so a missing metric fires and a returned one resolves.
    let fires = step_missing(&r, None, FIRST_SEEN, NOW - 150, NOW - 150, None, NOW);
    assert_eq!(event_of(&fires).kind, EventKind::Fired);
    let prev = fired_row(NOW - 3000, 700.0);
    let resolves = step_missing(
        &r,
        Some(&prev),
        FIRST_SEEN,
        NOW - 150,
        NOW - 150,
        Some(NOW - 150),
        NOW,
    );
    assert_eq!(event_of(&resolves).kind, EventKind::Resolved);
    // 151 s old: off line.
    assert_eq!(
        step_missing(&r, None, FIRST_SEEN, NOW - 151, NOW - 151, None, NOW),
        Step::default()
    );
    assert_eq!(
        step_missing(
            &r,
            Some(&prev),
            FIRST_SEEN,
            NOW - 151,
            NOW - 151,
            Some(NOW - 151),
            NOW
        ),
        Step::default()
    );
}

// ---------------------------------------------------------------------------
// Firing
// ---------------------------------------------------------------------------

#[test]
fn gap_up_to_hold_s_does_nothing() {
    let r = rule600();
    let last_ts = NOW - 60;
    for gap in [0, 1, 599, 600] {
        for prev in [None, Some(ok_row(NOW - 5000))] {
            let got = on_line(&r, prev.as_ref(), Some(last_ts - gap));
            assert_eq!(got, Step::default(), "gap {gap}");
        }
    }
}

#[test]
fn gap_of_hold_s_plus_one_fires() {
    let r = rule600();
    // The gap is 601 s on the sample clock; the metric was last seen 661 s ago.
    let metric_ts = NOW - 60 - 601;
    let got = on_line(&r, None, Some(metric_ts));
    let want = Step {
        state: Some(state(AlertState::Firing, NOW, Some(661.0), Some(NOW))),
        event: Some(NewEvent {
            kind: EventKind::Fired,
            ts: NOW,
            value: Some(661.0),
            title: "Сенсор частиц не отвечает".into(),
            message: "Метрики pm2_5_mass нет в пакетах уже 11 минут".into(),
            priority: Priority::High,
        }),
    };
    assert_eq!(got, want);
}

#[test]
fn fired_event_uses_rule_priority() {
    for priority in [Priority::Quiet, Priority::Normal, Priority::High] {
        let r = Rule {
            priority,
            ..missing_rule()
        };
        let got = on_line(&r, None, None);
        assert_eq!(event_of(&got).priority, priority);
    }
}

#[test]
fn metric_never_seen_fires_with_no_value_and_hold_s_as_the_duration() {
    let r = Rule {
        hold_s: 900,
        ..rule600()
    };
    let got = on_line(&r, None, None);
    let want = Step {
        state: Some(state(AlertState::Firing, NOW, None, Some(NOW))),
        event: Some(NewEvent {
            kind: EventKind::Fired,
            ts: NOW,
            value: None,
            title: "Сенсор частиц не отвечает".into(),
            message: "Метрики pm2_5_mass нет в пакетах уже 15 минут".into(),
            priority: Priority::High,
        }),
    };
    assert_eq!(got, want);
}

#[test]
fn brand_new_device_does_not_false_fire_before_hold_s() {
    // A freshly registered device (e.g. during SPS30's 30 s warmup) has
    // metric_ts = None, but has only existed for <= hold_s.
    let r = rule600();
    for age in [0, 30, 599, 600] {
        let first_seen = NOW - age;
        let got = step_missing(&r, None, first_seen, NOW - 5, NOW - 5, None, NOW);
        assert_eq!(got, Step::default(), "device age {age}s");
    }
    // Once the device has been around for hold_s + 1 s without the metric, fire.
    let got = step_missing(&r, None, NOW - 601, NOW - 5, NOW - 5, None, NOW);
    assert_eq!(event_of(&got).kind, EventKind::Fired);
}

#[test]
fn skewed_device_clock_does_not_fire() {
    // The device clock is 540 s behind the server (within the allowed skew), so
    // the newest sample and the newest sample with the metric are the same moment.
    let r = Rule {
        hold_s: 300,
        ..rule600()
    };
    let behind = NOW - 540;
    for prev in [None, Some(ok_row(NOW - 5000)), Some(pending(NOW - 5000))] {
        let got = step_missing(
            &r,
            prev.as_ref(),
            FIRST_SEEN,
            NOW - 5,
            behind,
            Some(behind),
            NOW,
        );
        assert_eq!(got, Step::default(), "{prev:?}");
    }
    // And a clock that runs ahead.
    let ahead = NOW + 540;
    let got = step_missing(&r, None, FIRST_SEEN, NOW - 5, ahead, Some(ahead), NOW);
    assert_eq!(got, Step::default());

    // When a device with an ahead clock genuinely loses the metric for 301 s,
    // `metric_ts` (NOW + 239) is still ahead of `NOW`, yet the reported age is
    // the 301 s sample-clock gap, never 0 ("меньше минуты").
    let got = step_missing(&r, None, FIRST_SEEN, NOW - 5, ahead, Some(ahead - 301), NOW);
    let ev = event_of(&got);
    assert_eq!(ev.kind, EventKind::Fired);
    assert_eq!(ev.value, Some(301.0));
    assert_eq!(ev.message, "Метрики pm2_5_mass нет в пакетах уже 5 минут");
}

// ---------------------------------------------------------------------------
// Firing, then silence, then back
// ---------------------------------------------------------------------------

#[test]
fn firing_device_goes_silent_changes_nothing() {
    let r = rule600();
    let seen = T0;
    let fired_now = seen + 12 * 60;
    let prev = fired_row(fired_now, 720.0);
    let later = fired_now + 1800;
    // last_seen is 30 minutes old: the device is silent, whatever the samples say.
    for metric_ts in [None, Some(seen), Some(fired_now - 10)] {
        let got = step_missing(
            &r,
            Some(&prev),
            FIRST_SEEN,
            fired_now - 10,
            fired_now - 10,
            metric_ts,
            later,
        );
        assert_eq!(got, Step::default(), "{metric_ts:?}");
    }
}

#[test]
fn back_with_the_metric_resolves_once() {
    let r = rule600();
    let mut sim = Sim::default();
    let seen = T0; // the last sample with pm2_5_mass

    // Fired 12 minutes after the metric was last seen.
    let fired_now = seen + 12 * 60;
    sim.apply(|p| {
        step_missing(
            &r,
            p,
            FIRST_SEEN,
            fired_now - 10,
            fired_now - 10,
            Some(seen),
            fired_now,
        )
    });
    assert_eq!(sim.current().state, AlertState::Firing);

    // The device goes silent: nothing.
    let step = sim.apply(|p| {
        step_missing(
            &r,
            p,
            FIRST_SEEN,
            fired_now - 10,
            fired_now - 10,
            Some(seen),
            fired_now + 1800,
        )
    });
    assert_eq!(step, Step::default());

    // It returns with the metric 47 minutes after it was last seen.
    let back = seen + 47 * 60;
    let now = back + 40;
    let step =
        sim.apply(|p| step_missing(&r, p, FIRST_SEEN, back + 30, back + 30, Some(back), now));
    let want = Step {
        state: Some(state(AlertState::Ok, now, Some(2820.0), None)),
        event: Some(NewEvent {
            kind: EventKind::Resolved,
            ts: now,
            value: Some(2820.0),
            title: "Сенсор частиц не отвечает: прошло".into(),
            message: "Метрика pm2_5_mass снова в пакетах, пропадала 47 минут".into(),
            priority: Priority::Quiet,
        }),
    };
    assert_eq!(step, want);

    // Exactly two events in the whole incident; later runs write nothing.
    let step = sim.apply(|p| {
        step_missing(
            &r,
            p,
            FIRST_SEEN,
            now + 25,
            now + 25,
            Some(now + 20),
            now + 30,
        )
    });
    assert_eq!(step, Step::default());
    let kinds: Vec<_> = sim.events.iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [EventKind::Fired, EventKind::Resolved]);
}

#[test]
fn back_without_the_metric_stays_firing() {
    let r = rule600();
    let prev = fired_row(NOW - 3000, 700.0);
    // On line again, but the newest sample with the metric is old or does not exist.
    for metric_ts in [None, Some(NOW - 60 - 601), Some(NOW - 60 - 5000)] {
        let got = on_line(&r, Some(&prev), metric_ts);
        assert_eq!(got, Step::default(), "{metric_ts:?}");
    }
}

#[test]
fn resolved_gap_without_value_starts_hold_s_before_fired_at() {
    let r = rule600();
    let fired_at = T0 + 1000;
    let prev = state(AlertState::Firing, fired_at, None, Some(fired_at));
    // The gap began at fired_at - hold_s = T0 + 400; the metric returned at T0 + 2200.
    let back = T0 + 2200;
    let got = step_missing(
        &r,
        Some(&prev),
        FIRST_SEEN,
        back + 5,
        back + 5,
        Some(back),
        back + 10,
    );
    let ev = event_of(&got);
    assert_eq!(ev.kind, EventKind::Resolved);
    assert_eq!(
        ev.message,
        "Метрика pm2_5_mass снова в пакетах, пропадала 30 минут"
    );
    assert_eq!(written(&got).state, AlertState::Ok);
}

#[test]
fn resolved_without_fired_at_has_no_duration() {
    let r = rule600();
    let prev = state(AlertState::Firing, T0, Some(720.0), None);
    let got = on_line(&r, Some(&prev), Some(NOW - 60));
    let ev = event_of(&got);
    assert_eq!(ev.kind, EventKind::Resolved);
    assert_eq!(ev.message, "Метрика pm2_5_mass снова в пакетах");
    assert_eq!(ev.title, "Сенсор частиц не отвечает: прошло");
    assert_eq!(written(&got).state, AlertState::Ok);
}

// ---------------------------------------------------------------------------
// Other rules
// ---------------------------------------------------------------------------

#[test]
fn rule_without_a_metric_is_default() {
    let r = Rule {
        metric: None,
        ..rule600()
    };
    for prev in all_states(NOW - 3000, NOW - 3000) {
        for metric_ts in [None, Some(NOW - 5000), Some(NOW - 60)] {
            let got = on_line(&r, prev.as_ref(), metric_ts);
            assert_eq!(got, Step::default(), "{prev:?} {metric_ts:?}");
        }
    }
}

#[test]
fn disabled_or_other_kind_is_default() {
    let broken = [
        Rule {
            enabled: false,
            ..rule600()
        },
        Rule {
            kind: RuleKind::Offline,
            ..rule600()
        },
        Rule {
            kind: RuleKind::Threshold,
            ..rule600()
        },
    ];
    for r in &broken {
        for prev in all_states(NOW - 3000, NOW - 3000) {
            for metric_ts in [None, Some(NOW - 60)] {
                let got = on_line(r, prev.as_ref(), metric_ts);
                assert_eq!(got, Step::default(), "{:?} {prev:?} {metric_ts:?}", r.kind);
            }
        }
    }
}
