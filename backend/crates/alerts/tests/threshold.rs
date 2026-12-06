//! `step_threshold`: the state machine of a threshold rule, for `gt` and `lt`.

mod common;

use aqm_alerts::{step_threshold, RESOLVED_SUFFIX};
use aqm_model::{AlertState, EventKind, Priority, Rule, RuleKind, RuleState, Step};
use common::*;

fn step(r: &Rule, prev: Option<&RuleState>, v: f64, now: i64) -> Step {
    step_threshold(r, prev, Some(v), now)
}

// ---------------------------------------------------------------------------
// No row / ok row
// ---------------------------------------------------------------------------

#[test]
fn no_row_normal_value_is_default() {
    for d in dirs() {
        for v in d.not_bad() {
            assert_eq!(
                step(&d.rule, None, v, T0),
                Step::default(),
                "{} {v}",
                d.name
            );
        }
    }
}

#[test]
fn no_row_bad_value_goes_pending_without_event() {
    for d in dirs() {
        let got = step(&d.rule, None, d.bad, T0);
        let want = Step {
            state: Some(state(AlertState::Pending, T0, Some(d.bad), None)),
            event: None,
        };
        assert_eq!(got, want, "{}", d.name);
    }
}

#[test]
fn ok_row_behaves_like_no_row() {
    for d in dirs() {
        // A leftover `fired_at` on an ok row must not matter either.
        let ok_rows = [
            ok_row(T0 - 5000),
            state(AlertState::Ok, T0 - 5000, Some(99.0), Some(T0 - 9000)),
        ];
        for hold_s in [0, 300] {
            let r = Rule {
                hold_s,
                ..d.rule.clone()
            };
            for row in &ok_rows {
                for v in [d.bad, d.at_fire, d.band, d.at_clear, d.normal] {
                    assert_eq!(
                        step(&r, Some(row), v, T0),
                        step(&r, None, v, T0),
                        "{} hold {hold_s} value {v}",
                        d.name
                    );
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Values and rules that never do anything
// ---------------------------------------------------------------------------

#[test]
fn absent_nan_or_infinite_value_is_default_in_every_state() {
    for d in dirs() {
        for prev in all_states(T0, T0) {
            for value in [
                None,
                Some(f64::NAN),
                Some(f64::INFINITY),
                Some(f64::NEG_INFINITY),
            ] {
                // Late enough that a real value would change every state.
                let got = step_threshold(&d.rule, prev.as_ref(), value, T0 + 5000);
                assert_eq!(got, Step::default(), "{} {prev:?} {value:?}", d.name);
            }
        }
    }
}

#[test]
fn disabled_wrong_kind_or_incomplete_rule_is_default() {
    for d in dirs() {
        let broken = [
            (
                "disabled",
                Rule {
                    enabled: false,
                    ..d.rule.clone()
                },
            ),
            (
                "offline kind",
                Rule {
                    kind: RuleKind::Offline,
                    ..d.rule.clone()
                },
            ),
            (
                "missing kind",
                Rule {
                    kind: RuleKind::Missing,
                    ..d.rule.clone()
                },
            ),
            (
                "no op",
                Rule {
                    op: None,
                    ..d.rule.clone()
                },
            ),
            (
                "no fire_at",
                Rule {
                    fire_at: None,
                    ..d.rule.clone()
                },
            ),
        ];
        for (what, r) in &broken {
            for hold_s in [0, 300] {
                let r = Rule {
                    hold_s,
                    ..r.clone()
                };
                for prev in all_states(T0, T0) {
                    for v in [d.bad, d.band, d.normal] {
                        let got = step(&r, prev.as_ref(), v, T0 + 5000);
                        assert_eq!(got, Step::default(), "{} {what} {prev:?} {v}", d.name);
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Exact thresholds
// ---------------------------------------------------------------------------

#[test]
fn value_equal_to_fire_at_is_not_bad() {
    for d in dirs() {
        // No row: nothing starts.
        assert_eq!(
            step(&d.rule, None, d.at_fire, T0),
            Step::default(),
            "{}",
            d.name
        );
        // Pending: the condition lapsed.
        let got = step(&d.rule, Some(&pending(T0)), d.at_fire, T0 + 10);
        assert_eq!(written(&got).state, AlertState::Ok, "{}", d.name);
        assert!(got.event.is_none());
        // hold_s = 0: no fire either.
        let r0 = Rule {
            hold_s: 0,
            ..d.rule.clone()
        };
        assert_eq!(
            step(&r0, None, d.at_fire, T0),
            Step::default(),
            "{}",
            d.name
        );
    }
}

#[test]
fn value_equal_to_clear_at_is_normal() {
    for d in dirs() {
        // Firing -> clearing.
        let got = step(&d.rule, Some(&firing(T0, T0)), d.at_clear, T0 + 10);
        assert_eq!(written(&got).state, AlertState::Clearing, "{}", d.name);
        // Clearing for long enough -> resolved.
        let got = step(&d.rule, Some(&clearing(T0 + 10, T0)), d.at_clear, T0 + 310);
        assert_eq!(written(&got).state, AlertState::Ok, "{}", d.name);
        assert_eq!(event_of(&got).kind, EventKind::Resolved);
    }
}

#[test]
fn without_clear_at_fire_at_is_the_clear_threshold() {
    for d in dirs() {
        let r = Rule {
            clear_at: None,
            ..d.rule.clone()
        };
        // Bad values still start an alert; fire_at itself does not.
        assert_eq!(
            written(&step(&r, None, d.bad, T0)).state,
            AlertState::Pending
        );
        assert_eq!(step(&r, None, d.at_fire, T0), Step::default());

        // Firing: a bad value changes nothing, fire_at and the good side clear it.
        let f = firing(T0, T0);
        assert_eq!(
            step(&r, Some(&f), d.bad, T0 + 10),
            Step::default(),
            "{}",
            d.name
        );
        for v in [d.at_fire, d.band, d.at_clear, d.normal] {
            let got = step(&r, Some(&f), v, T0 + 10);
            assert_eq!(written(&got).state, AlertState::Clearing, "{} {v}", d.name);
        }

        // Clearing: a bad value brings it back, fire_at keeps it clearing.
        let c = clearing(T0 + 10, T0);
        let got = step(&r, Some(&c), d.bad, T0 + 20);
        assert_eq!(written(&got).state, AlertState::Firing, "{}", d.name);
        assert_eq!(step(&r, Some(&c), d.at_fire, T0 + 20), Step::default());
    }
}

// ---------------------------------------------------------------------------
// Pending
// ---------------------------------------------------------------------------

#[test]
fn pending_value_back_to_not_bad_writes_ok_without_event() {
    for d in dirs() {
        // In the band, at clear_at, below clear_at: any value that is not bad.
        for v in d.not_bad() {
            let got = step(&d.rule, Some(&pending(T0)), v, T0 + 100);
            let want = Step {
                state: Some(state(AlertState::Ok, T0 + 100, Some(v), None)),
                event: None,
            };
            assert_eq!(got, want, "{} {v}", d.name);
        }
    }
}

#[test]
fn pending_still_bad_before_hold_is_default() {
    for d in dirs() {
        for held in [0, 1, 150, 299] {
            let got = step(&d.rule, Some(&pending(T0)), d.bad, T0 + held);
            assert_eq!(got, Step::default(), "{} held {held}", d.name);
        }
    }
}

#[test]
fn pending_fires_when_held_reaches_hold_s() {
    for d in dirs() {
        let prev = state(AlertState::Pending, T0, Some(d.bad), None);
        let now = T0 + 300;
        let got = step(&d.rule, Some(&prev), d.bad, now);

        assert_eq!(
            written(&got),
            &state(AlertState::Firing, now, Some(d.bad), Some(now)),
            "{}",
            d.name
        );
        let ev = event_of(&got);
        assert_eq!(ev.kind, EventKind::Fired);
        assert_eq!(ev.ts, now);
        assert_eq!(ev.value, Some(d.bad));
        assert_eq!(ev.title, d.rule.title);
        assert_eq!(ev.message, format!("{}, держится 5 минут", d.text(d.bad)));
    }
}

#[test]
fn fired_message_counts_held_from_now_minus_since() {
    for d in dirs() {
        // The packet that fires may come well after hold_s; D is the real time held.
        let prev = state(AlertState::Pending, T0, Some(d.bad), None);
        let got = step(&d.rule, Some(&prev), d.bad, T0 + 7 * 60 + 20);
        assert_eq!(
            event_of(&got).message,
            format!("{}, держится 7 минут", d.text(d.bad)),
            "{}",
            d.name
        );
        // The row and the event carry the value of this packet, not of the pending row.
        let worse = if d.bad > d.at_fire {
            d.bad + 1.0
        } else {
            d.bad - 1.0
        };
        let got = step(&d.rule, Some(&prev), worse, T0 + 300);
        assert_eq!(written(&got).value, Some(worse));
        assert_eq!(event_of(&got).value, Some(worse));
        assert_eq!(
            event_of(&got).message,
            format!("{}, держится 5 минут", d.text(worse))
        );
    }
}

// ---------------------------------------------------------------------------
// Firing
// ---------------------------------------------------------------------------

#[test]
fn firing_band_or_bad_value_is_default() {
    for d in dirs() {
        for v in d.not_normal() {
            // Whatever the time: held does not matter while firing.
            for now in [T0 + 1, T0 + 3000] {
                let got = step(&d.rule, Some(&firing(T0, T0)), v, now);
                assert_eq!(got, Step::default(), "{} {v}", d.name);
            }
        }
    }
}

#[test]
fn firing_normal_goes_clearing_and_keeps_fired_at() {
    for d in dirs() {
        for v in [d.at_clear, d.normal] {
            let prev = firing(T0 + 400, T0 + 100);
            let got = step(&d.rule, Some(&prev), v, T0 + 900);
            let want = Step {
                state: Some(state(
                    AlertState::Clearing,
                    T0 + 900,
                    Some(v),
                    Some(T0 + 100),
                )),
                event: None,
            };
            assert_eq!(got, want, "{} {v}", d.name);
        }
    }
}

// ---------------------------------------------------------------------------
// Clearing
// ---------------------------------------------------------------------------

#[test]
fn clearing_band_or_bad_value_returns_to_firing_silently() {
    for d in dirs() {
        for v in d.not_normal() {
            let prev = clearing(T0 + 500, T0 + 100);
            let got = step(&d.rule, Some(&prev), v, T0 + 600);
            let want = Step {
                state: Some(state(AlertState::Firing, T0 + 600, Some(v), Some(T0 + 100))),
                event: None,
            };
            assert_eq!(got, want, "{} {v}", d.name);
        }
    }
}

#[test]
fn clearing_normal_before_hold_is_default() {
    for d in dirs() {
        for held in [0, 1, 150, 299] {
            for v in [d.at_clear, d.normal] {
                let got = step(&d.rule, Some(&clearing(T0, T0 - 900)), v, T0 + held);
                assert_eq!(got, Step::default(), "{} held {held} {v}", d.name);
            }
        }
    }
}

#[test]
fn clearing_normal_for_hold_s_resolves() {
    for d in dirs() {
        // Fired at T0, normal since T0 + 3000, resolved 300 s later: lasted 55 minutes.
        let prev = clearing(T0 + 3000, T0);
        let now = T0 + 3300;
        let v = d.normal;
        let got = step(&d.rule, Some(&prev), v, now);

        assert_eq!(
            written(&got),
            &state(AlertState::Ok, now, Some(v), None),
            "{}",
            d.name
        );
        let ev = event_of(&got);
        assert_eq!(ev.kind, EventKind::Resolved);
        assert_eq!(ev.ts, now);
        assert_eq!(ev.value, Some(v));
        assert_eq!(ev.title, format!("{}: прошло", d.rule.title));
        assert_eq!(ev.priority, Priority::Quiet);
        // D = now - fired_at, not now - since.
        assert_eq!(
            ev.message,
            format!("Сейчас {}, длилось 55 минут", d.text(v))
        );

        // Later than hold_s still resolves.
        let got = step(&d.rule, Some(&prev), v, now + 3600);
        assert_eq!(event_of(&got).kind, EventKind::Resolved);
    }
}

#[test]
fn clearing_without_fired_at_resolves_without_duration() {
    for d in dirs() {
        let prev = state(AlertState::Clearing, T0, Some(d.normal), None);
        let got = step(&d.rule, Some(&prev), d.normal, T0 + 300);
        let ev = event_of(&got);
        assert_eq!(ev.kind, EventKind::Resolved);
        assert_eq!(
            ev.message,
            format!("Сейчас {}", d.text(d.normal)),
            "{}",
            d.name
        );
        assert_eq!(written(&got).state, AlertState::Ok);
        assert_eq!(written(&got).fired_at, None);
    }
}

// ---------------------------------------------------------------------------
// Whole incidents
// ---------------------------------------------------------------------------

#[test]
fn fire_clear_fire_clear_ok_yields_two_events_counted_from_first_fired_at() {
    for d in dirs() {
        let r = &d.rule;
        let mut sim = Sim::default();
        let t = |s: i64| T0 + s;

        sim.apply(|p| step(r, p, d.bad, t(0)));
        assert_eq!(sim.current().state, AlertState::Pending);
        sim.apply(|p| step(r, p, d.bad, t(300)));
        assert_eq!(sim.current().state, AlertState::Firing);
        assert_eq!(sim.current().fired_at, Some(t(300)));
        sim.apply(|p| step(r, p, d.normal, t(400)));
        assert_eq!(sim.current().state, AlertState::Clearing);
        // Back into the band: firing again, the first fired_at is kept.
        sim.apply(|p| step(r, p, d.band, t(450)));
        assert_eq!(sim.current().state, AlertState::Firing);
        assert_eq!(sim.current().since, t(450));
        assert_eq!(sim.current().fired_at, Some(t(300)));
        sim.apply(|p| step(r, p, d.normal, t(1000)));
        assert_eq!(sim.current().state, AlertState::Clearing);
        assert_eq!(sim.current().fired_at, Some(t(300)));
        // Not yet held for 300 s.
        sim.apply(|p| step(r, p, d.normal, t(1299)));
        assert_eq!(sim.events.len(), 1);
        sim.apply(|p| step(r, p, d.normal, t(1320)));
        assert_eq!(sim.current().state, AlertState::Ok);

        let kinds: Vec<_> = sim.events.iter().map(|e| e.kind).collect();
        assert_eq!(kinds, [EventKind::Fired, EventKind::Resolved], "{}", d.name);
        // 1320 - 300 = 1020 s = 17 minutes (counting from the second firing would say 14).
        assert_eq!(
            sim.events[1].message,
            format!("Сейчас {}, длилось 17 минут", d.text(d.normal)),
            "{}",
            d.name
        );
    }
}

// ---------------------------------------------------------------------------
// hold_s = 0 and negative
// ---------------------------------------------------------------------------

#[test]
fn hold_zero_fires_at_once_with_value_only_message() {
    for d in dirs() {
        let r = Rule {
            hold_s: 0,
            ..d.rule.clone()
        };
        let got = step(&r, None, d.bad, T0);
        assert_eq!(
            written(&got),
            &state(AlertState::Firing, T0, Some(d.bad), Some(T0)),
            "{}",
            d.name
        );
        let ev = event_of(&got);
        assert_eq!(ev.kind, EventKind::Fired);
        assert_eq!(ev.ts, T0);
        assert_eq!(ev.value, Some(d.bad));
        assert_eq!(ev.message, d.text(d.bad));
        // A row that says ok behaves the same.
        assert_eq!(step(&r, Some(&ok_row(T0 - 60)), d.bad, T0), got);
    }
}

#[test]
fn hold_zero_firing_resolves_directly() {
    for d in dirs() {
        let r = Rule {
            hold_s: 0,
            ..d.rule.clone()
        };
        let prev = firing(T0 + 60, T0);
        for v in d.not_normal() {
            assert_eq!(
                step(&r, Some(&prev), v, T0 + 90),
                Step::default(),
                "{} {v}",
                d.name
            );
        }
        for v in [d.at_clear, d.normal] {
            let got = step(&r, Some(&prev), v, T0 + 90);
            assert_eq!(
                written(&got),
                &state(AlertState::Ok, T0 + 90, Some(v), None),
                "{} {v}",
                d.name
            );
            let ev = event_of(&got);
            assert_eq!(ev.kind, EventKind::Resolved);
            assert_eq!(ev.ts, T0 + 90);
            assert_eq!(ev.value, Some(v));
            assert_eq!(ev.priority, Priority::Quiet);
            assert_eq!(
                ev.message,
                format!("Сейчас {}, длилось 1 минуту", d.text(v)),
                "{}",
                d.name
            );
        }
    }
}

#[test]
fn negative_hold_s_behaves_as_zero() {
    for d in dirs() {
        let zero = Rule {
            hold_s: 0,
            ..d.rule.clone()
        };
        for hold_s in [-1, -300, i64::MIN] {
            let neg = Rule {
                hold_s,
                ..d.rule.clone()
            };
            let from_none = |r: &Rule| step(r, None, d.bad, T0);
            assert_eq!(from_none(&neg), from_none(&zero), "{} {hold_s}", d.name);
            assert!(from_none(&neg).event.is_some());

            let prev = firing(T0 + 60, T0);
            for v in [d.bad, d.band, d.at_clear, d.normal] {
                assert_eq!(
                    step(&neg, Some(&prev), v, T0 + 90),
                    step(&zero, Some(&prev), v, T0 + 90),
                    "{} {hold_s} {v}",
                    d.name
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Clock going backwards
// ---------------------------------------------------------------------------

#[test]
fn now_before_since_does_not_count_as_held() {
    for d in dirs() {
        // Pending, still bad: not fired.
        let got = step(&d.rule, Some(&pending(T0 + 1000)), d.bad, T0);
        assert_eq!(got, Step::default(), "{}", d.name);
        // Clearing, still normal: not resolved.
        let got = step(&d.rule, Some(&clearing(T0 + 1000, T0 - 900)), d.normal, T0);
        assert_eq!(got, Step::default(), "{}", d.name);
    }
}

// ---------------------------------------------------------------------------
// Event fields
// ---------------------------------------------------------------------------

#[test]
fn fired_event_uses_rule_priority_and_title() {
    for d in dirs() {
        for priority in [Priority::Quiet, Priority::Normal, Priority::High] {
            let r = Rule {
                priority,
                hold_s: 0,
                ..d.rule.clone()
            };
            let got = step(&r, None, d.bad, T0 + 7);
            let ev = event_of(&got);
            assert_eq!(ev.kind, EventKind::Fired);
            assert_eq!(ev.priority, priority, "{}", d.name);
            assert_eq!(ev.title, d.rule.title);
            assert_eq!(ev.ts, T0 + 7);
            assert_eq!(ev.value, Some(d.bad));
        }
    }
}

#[test]
fn resolved_event_is_always_quiet_with_suffix_title() {
    assert_eq!(RESOLVED_SUFFIX, ": прошло");
    for d in dirs() {
        for priority in [Priority::Quiet, Priority::Normal, Priority::High] {
            let r = Rule {
                priority,
                hold_s: 0,
                ..d.rule.clone()
            };
            let got = step(&r, Some(&firing(T0, T0)), d.normal, T0 + 7);
            let ev = event_of(&got);
            assert_eq!(ev.kind, EventKind::Resolved);
            assert_eq!(ev.priority, Priority::Quiet, "{} {priority:?}", d.name);
            assert_eq!(ev.title, format!("{}{}", d.rule.title, RESOLVED_SUFFIX));
            assert_eq!(ev.title, format!("{}: прошло", d.rule.title));
            assert_eq!(ev.ts, T0 + 7);
            assert_eq!(ev.value, Some(d.normal));
        }
    }
}

#[test]
fn resolved_title_follows_an_edited_rule_title() {
    for d in dirs() {
        let mut sim = Sim::default();
        let before = Rule {
            priority: Priority::High,
            ..d.rule.clone()
        };
        sim.apply(|p| step(&before, p, d.bad, T0));
        sim.apply(|p| step(&before, p, d.bad, T0 + 300));
        assert_eq!(sim.events[0].title, d.rule.title);

        // The rule is edited while the alert is active.
        let after = Rule {
            title: "Новый заголовок".into(),
            priority: Priority::Normal,
            ..d.rule.clone()
        };
        sim.apply(|p| step(&after, p, d.normal, T0 + 400));
        sim.apply(|p| step(&after, p, d.normal, T0 + 700));

        assert_eq!(sim.events.len(), 2, "{}", d.name);
        assert_eq!(
            sim.events[0].title, d.rule.title,
            "the fired event keeps its title"
        );
        assert_eq!(sim.events[1].title, "Новый заголовок: прошло");
        assert_eq!(sim.events[1].priority, Priority::Quiet);
    }
}
