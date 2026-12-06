//! `step_offline`: a device that stopped sending packets.

mod common;

use aqm_alerts::step_offline;
use aqm_model::{AlertState, EventKind, NewEvent, Priority, Rule, RuleKind, RuleState, Step};
use common::*;

/// The `offline` rule of the scope: `hold_s = 600`, loud, so priority mix-ups show.
fn rule600() -> Rule {
    Rule {
        priority: Priority::High,
        ..offline_rule()
    }
}

/// The row a firing run leaves: silent for `silent_for` at `now`.
fn fired_row(now: i64, silent_for: i64) -> RuleState {
    state(AlertState::Firing, now, Some(silent_for as f64), Some(now))
}

// ---------------------------------------------------------------------------
// Firing
// ---------------------------------------------------------------------------

#[test]
fn silent_for_up_to_hold_s_does_nothing() {
    let r = rule600();
    for silent_for in [0, 1, 150, 599, 600] {
        for prev in [None, Some(ok_row(T0 - 5000))] {
            let got = step_offline(&r, prev.as_ref(), T0, T0 + silent_for);
            assert_eq!(got, Step::default(), "silent {silent_for}");
        }
    }
}

#[test]
fn silent_for_hold_s_plus_one_fires() {
    let r = rule600();
    let now = T0 + 601;
    let got = step_offline(&r, None, T0, now);
    let want = Step {
        state: Some(state(AlertState::Firing, now, Some(601.0), Some(now))),
        event: Some(NewEvent {
            kind: EventKind::Fired,
            ts: now,
            value: Some(601.0),
            title: "Датчик молчит".into(),
            message: "Последний пакет 10 минут назад".into(),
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
            ..offline_rule()
        };
        let got = step_offline(&r, None, T0, T0 + 900);
        assert_eq!(event_of(&got).priority, priority);
        assert_eq!(event_of(&got).kind, EventKind::Fired);
    }
}

#[test]
fn firing_while_silence_continues_is_default() {
    let r = rule600();
    let prev = fired_row(T0 + 601, 601);
    // Between 151 and hold_s, and beyond hold_s: no write, no second event.
    for silent_for in [151, 152, 300, 599, 600, 601, 5000, 86_400] {
        let got = step_offline(&r, Some(&prev), T0, T0 + silent_for);
        assert_eq!(got, Step::default(), "silent {silent_for}");
    }
}

// ---------------------------------------------------------------------------
// Resolving
// ---------------------------------------------------------------------------

/// A rule that fired after 12 minutes of silence since `T0`, and the packet that
/// ends the silence 47 minutes after `T0`.
fn fired_and_back() -> (Rule, RuleState, i64) {
    let r = rule600();
    let fired = step_offline(&r, None, T0, T0 + 12 * 60);
    (r, written(&fired).clone(), T0 + 47 * 60)
}

#[test]
fn back_on_line_resolves_with_the_length_of_the_silence() {
    let (r, prev, last_seen) = fired_and_back();
    // The schedule may run a little after the first packet: up to 150 s old counts.
    for silent_for in [0, 1, 20, 150] {
        let now = last_seen + silent_for;
        let got = step_offline(&r, Some(&prev), last_seen, now);
        let want = Step {
            state: Some(state(AlertState::Ok, now, Some(2820.0), None)),
            event: Some(NewEvent {
                kind: EventKind::Resolved,
                ts: now,
                value: Some(2820.0),
                title: "Датчик молчит: прошло".into(),
                message: "Снова на связи, молчал 47 минут".into(),
                priority: Priority::Quiet,
            }),
        };
        assert_eq!(got, want, "silent {silent_for}");
    }
}

#[test]
fn not_yet_on_line_again_stays_firing() {
    let (r, prev, last_seen) = fired_and_back();
    // 151 s old is still "off line" for the rule's hold of 600.
    for silent_for in [151, 300, 600, 601, 3000] {
        let got = step_offline(&r, Some(&prev), last_seen, last_seen + silent_for);
        assert_eq!(got, Step::default(), "silent {silent_for}");
    }
}

#[test]
fn resolved_silence_without_value_starts_hold_s_before_fired_at() {
    let r = rule600();
    let fired_at = T0 + 1000;
    let prev = state(AlertState::Firing, fired_at, None, Some(fired_at));
    // Silence began at fired_at - hold_s = T0 + 400; the packet came at T0 + 1900.
    let last_seen = T0 + 1900;
    let got = step_offline(&r, Some(&prev), last_seen, last_seen + 10);
    let ev = event_of(&got);
    assert_eq!(ev.kind, EventKind::Resolved);
    assert_eq!(ev.message, "Снова на связи, молчал 25 минут");
    assert_eq!(written(&got).state, AlertState::Ok);
}

#[test]
fn resolved_without_fired_at_has_no_duration() {
    let r = rule600();
    let prev = state(AlertState::Firing, T0, Some(700.0), None);
    let got = step_offline(&r, Some(&prev), T0 + 5000, T0 + 5010);
    let ev = event_of(&got);
    assert_eq!(ev.kind, EventKind::Resolved);
    assert_eq!(ev.message, "Снова на связи");
    assert_eq!(ev.title, "Датчик молчит: прошло");
    assert_eq!(ev.priority, Priority::Quiet);
    assert_eq!(written(&got).state, AlertState::Ok);
}

#[test]
fn now_before_last_seen_counts_as_on_line() {
    let r = rule600();
    // Not firing: a last_seen in the future is not silence.
    assert_eq!(step_offline(&r, None, T0 + 1000, T0), Step::default());
    assert_eq!(
        step_offline(&r, Some(&ok_row(T0 - 100)), T0 + 1000, T0),
        Step::default()
    );
    // Firing: it resolves.
    let prev = fired_row(T0 + 700, 700);
    let got = step_offline(&r, Some(&prev), T0 + 1030, T0 + 1000);
    assert_eq!(event_of(&got).kind, EventKind::Resolved);
    assert_eq!(event_of(&got).message, "Снова на связи, молчал 17 минут");
    assert_eq!(written(&got).state, AlertState::Ok);
    assert_eq!(written(&got).since, T0 + 1000);
}

// ---------------------------------------------------------------------------
// Called per packet
// ---------------------------------------------------------------------------

#[test]
fn per_packet_call_writes_nothing_while_ok() {
    let r = rule600();
    let mut sim = Sim::default();
    for i in 0..10 {
        let now = T0 + i * 50;
        let step = sim.apply(|p| step_offline(&r, p, now, now));
        assert_eq!(step, Step::default(), "packet {i}");
    }
    assert!(sim.state.is_none());
    // The same with an ok row.
    let ok = ok_row(T0 - 1000);
    assert_eq!(step_offline(&r, Some(&ok), T0, T0), Step::default());
}

#[test]
fn per_packet_call_resolves_with_the_exact_silence() {
    let r = rule600();
    let mut sim = Sim::default();
    // Last packet at T0; the schedule notices 12 minutes later.
    sim.apply(|p| step_offline(&r, p, T0, T0 + 12 * 60));
    // Silent run: more schedule runs change nothing.
    let step = sim.apply(|p| step_offline(&r, p, T0, T0 + 30 * 60));
    assert_eq!(step, Step::default());
    // The first packet back, at T0 + 50 minutes: last_seen = now.
    let back = T0 + 50 * 60;
    let step = sim.apply(|p| step_offline(&r, p, back, back));
    assert_eq!(event_of(&step).message, "Снова на связи, молчал 50 минут");
    assert_eq!(event_of(&step).value, Some(3000.0));
    assert_eq!(sim.current().state, AlertState::Ok);
    // And the next packets write nothing.
    let step = sim.apply(|p| step_offline(&r, p, back + 50, back + 50));
    assert_eq!(step, Step::default());
    assert_eq!(sim.events.len(), 2);
}

// ---------------------------------------------------------------------------
// Stale rows
// ---------------------------------------------------------------------------

#[test]
fn stale_pending_row_counts_as_not_active() {
    let r = rule600();
    let old = T0 - 100_000;
    let prev = state(AlertState::Pending, old, Some(1.0), None);
    // Silent for long: fires like with no row.
    let fires = step_offline(&r, None, T0, T0 + 601);
    assert!(fires.event.is_some());
    assert_eq!(step_offline(&r, Some(&prev), T0, T0 + 601), fires);
    // On line: nothing to resolve, nothing to write.
    for silent_for in [0, 100, 150, 300, 600] {
        let got = step_offline(&r, Some(&prev), T0, T0 + silent_for);
        assert_eq!(got, Step::default(), "silent {silent_for}");
    }
}

#[test]
fn stale_clearing_row_counts_as_active() {
    let r = rule600();
    let old = T0 - 100_000;
    // Fired 99 000 s ago after 700 s of silence; the row says clearing.
    let prev = state(AlertState::Clearing, old, Some(700.0), Some(old + 1000));
    let firing_row = state(AlertState::Firing, old, Some(700.0), Some(old + 1000));

    // Back on line: resolves exactly as a firing row would.
    for silent_for in [0, 20, 150] {
        let got = step_offline(&r, Some(&prev), T0, T0 + silent_for);
        assert_eq!(
            event_of(&got).kind,
            EventKind::Resolved,
            "silent {silent_for}"
        );
        assert_eq!(written(&got).state, AlertState::Ok);
        assert_eq!(
            got,
            step_offline(&r, Some(&firing_row), T0, T0 + silent_for)
        );
    }
    // Still silent: no second `fired`.
    for silent_for in [151, 601, 5000] {
        let got = step_offline(&r, Some(&prev), T0, T0 + silent_for);
        assert_eq!(got, Step::default(), "silent {silent_for}");
    }
}

// ---------------------------------------------------------------------------
// Other rules and bounds
// ---------------------------------------------------------------------------

#[test]
fn disabled_or_other_kind_is_default() {
    let broken = [
        Rule {
            enabled: false,
            ..rule600()
        },
        Rule {
            kind: RuleKind::Threshold,
            ..rule600()
        },
        Rule {
            kind: RuleKind::Missing,
            metric: Some("pm2_5_mass".into()),
            ..rule600()
        },
    ];
    for r in &broken {
        for prev in all_states(T0, T0) {
            // Silent for a day, and on line again.
            for (last_seen, now) in [(T0, T0 + 86_400), (T0, T0)] {
                let got = step_offline(r, prev.as_ref(), last_seen, now);
                assert_eq!(got, Step::default(), "{:?} {prev:?}", r.kind);
            }
        }
    }
}

#[test]
fn minimum_hold_of_150_seconds() {
    let r = Rule {
        hold_s: 150,
        ..rule600()
    };
    assert_eq!(step_offline(&r, None, T0, T0 + 150), Step::default());
    assert!(step_offline(&r, None, T0, T0 + 151).event.is_some());
    // Firing: 150 s old is on line, 151 s is not.
    let prev = fired_row(T0 + 151, 151);
    let got = step_offline(&r, Some(&prev), T0 + 200, T0 + 350);
    assert_eq!(event_of(&got).kind, EventKind::Resolved);
    assert_eq!(
        step_offline(&r, Some(&prev), T0 + 200, T0 + 351),
        Step::default()
    );
}
