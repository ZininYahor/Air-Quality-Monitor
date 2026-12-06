//! Smoke checks of the main paths. The full suite lives elsewhere.

use super::*;
use aqm_model::{
    metric_index, AlertState, EventKind, NewEvent, Op, Priority, Rule, RuleInput, RuleKind,
    RuleState, Step, METRIC_UNITS,
};

const T0: i64 = 1_796_211_600;

fn unit(metric: &str) -> &'static str {
    METRIC_UNITS[metric_index(metric).unwrap()]
}

fn rule(kind: RuleKind) -> Rule {
    Rule {
        id: 1,
        device_id: None,
        kind,
        metric: None,
        op: None,
        fire_at: None,
        clear_at: None,
        hold_s: 300,
        title: String::new(),
        priority: Priority::Normal,
        enabled: true,
        updated_at: 0,
    }
}

fn pm25_rule() -> Rule {
    Rule {
        metric: Some("pm2_5_mass".into()),
        op: Some(Op::Gt),
        fire_at: Some(35.0),
        clear_at: Some(25.0),
        title: "PM2.5 высокий".into(),
        ..rule(RuleKind::Threshold)
    }
}

/// Runs one step and carries the written state forward, like the worker does.
fn run(
    state: &mut Option<RuleState>,
    f: impl FnOnce(Option<&RuleState>) -> Step,
) -> Option<NewEvent> {
    let step = f(state.as_ref());
    if let Some(s) = step.state {
        *state = Some(s);
    }
    step.event
}

#[test]
fn threshold_full_incident() {
    let r = pm25_rule();
    let mut st: Option<RuleState> = None;
    let u = unit("pm2_5_mass");

    // Normal value, no row: no write.
    assert_eq!(step_threshold(&r, None, Some(20.0), T0), Step::default());
    // Packet without the metric: nothing.
    assert_eq!(step_threshold(&r, None, None, T0), Step::default());

    assert!(run(&mut st, |p| step_threshold(&r, p, Some(40.0), T0)).is_none());
    assert_eq!(st.as_ref().unwrap().state, AlertState::Pending);
    // Still bad, not yet held: no write.
    assert_eq!(
        step_threshold(&r, st.as_ref(), Some(41.0), T0 + 250),
        Step::default()
    );

    let fired = run(&mut st, |p| step_threshold(&r, p, Some(48.2), T0 + 320)).unwrap();
    assert_eq!(fired.kind, EventKind::Fired);
    assert_eq!(fired.title, "PM2.5 высокий");
    assert_eq!(fired.message, format!("48,2 {u}, держится 5 минут"));
    assert_eq!(fired.priority, Priority::Normal);
    assert_eq!(st.as_ref().unwrap().fired_at, Some(T0 + 320));

    // Between clear_at and fire_at: firing stays, no write.
    assert_eq!(
        step_threshold(&r, st.as_ref(), Some(30.0), T0 + 400),
        Step::default()
    );
    // Down to clear_at (inclusive): clearing.
    assert!(run(&mut st, |p| step_threshold(&r, p, Some(25.0), T0 + 500)).is_none());
    assert_eq!(st.as_ref().unwrap().state, AlertState::Clearing);
    // Worse than clear_at again: back to firing, silently, fired_at kept.
    assert!(run(&mut st, |p| step_threshold(&r, p, Some(26.0), T0 + 550)).is_none());
    assert_eq!(st.as_ref().unwrap().state, AlertState::Firing);
    assert_eq!(st.as_ref().unwrap().fired_at, Some(T0 + 320));

    assert!(run(&mut st, |p| step_threshold(&r, p, Some(12.0), T0 + 2500)).is_none());
    // Normal, but not yet for hold_s: no write.
    assert_eq!(
        step_threshold(&r, st.as_ref(), Some(11.0), T0 + 2700),
        Step::default()
    );
    let resolved = run(&mut st, |p| {
        step_threshold(&r, p, Some(11.3), T0 + 320 + 42 * 60)
    })
    .unwrap();
    assert_eq!(resolved.kind, EventKind::Resolved);
    assert_eq!(resolved.title, "PM2.5 высокий: прошло");
    assert_eq!(
        resolved.message,
        format!("Сейчас 11,3 {u}, длилось 42 минуты")
    );
    assert_eq!(resolved.priority, Priority::Quiet);
    assert_eq!(
        st.unwrap(),
        RuleState {
            state: AlertState::Ok,
            since: T0 + 320 + 42 * 60,
            value: Some(11.3),
            fired_at: None
        }
    );
}

#[test]
fn threshold_pending_drops_back_and_hold_zero() {
    let r = pm25_rule();
    let pending = RuleState {
        state: AlertState::Pending,
        since: T0,
        value: Some(40.0),
        fired_at: None,
    };
    // In the band between clear_at and fire_at: the condition no longer holds.
    let step = step_threshold(&r, Some(&pending), Some(30.0), T0 + 100);
    assert_eq!(step.state.unwrap().state, AlertState::Ok);
    assert!(step.event.is_none());

    let r0 = Rule {
        hold_s: 0,
        op: Some(Op::Lt),
        fire_at: Some(10.0),
        clear_at: None,
        metric: Some("temperature_celsius".into()),
        title: "Холодно".into(),
        ..pm25_rule()
    };
    let fired = step_threshold(&r0, None, Some(-3.04), T0);
    assert_eq!(fired.state.as_ref().unwrap().state, AlertState::Firing);
    assert_eq!(
        fired.event.unwrap().message,
        format!("-3,0 {}", unit("temperature_celsius"))
    );
    // Exactly on fire_at = clear_at counts as normal; with hold 0 it resolves at once.
    let resolved = step_threshold(&r0, fired.state.as_ref(), Some(10.0), T0 + 90);
    assert_eq!(resolved.state.unwrap().state, AlertState::Ok);
    assert_eq!(
        resolved.event.unwrap().message,
        format!(
            "Сейчас 10,0 {}, длилось 1 минуту",
            unit("temperature_celsius")
        )
    );
}

#[test]
fn offline_full_incident() {
    let r = Rule {
        hold_s: 600,
        title: "Датчик молчит".into(),
        priority: Priority::Quiet,
        ..rule(RuleKind::Offline)
    };
    let mut st: Option<RuleState> = None;
    let last = T0;
    assert_eq!(step_offline(&r, None, last, last + 600), Step::default());

    let fired = run(&mut st, |p| step_offline(&r, p, last, last + 12 * 60)).unwrap();
    assert_eq!(fired.title, "Датчик молчит");
    assert_eq!(fired.message, "Последний пакет 12 минут назад");
    assert_eq!(fired.value, Some(720.0));
    // Still silent: no write.
    assert_eq!(
        step_offline(&r, st.as_ref(), last, last + 30 * 60),
        Step::default()
    );

    // Back: first packet 47 minutes after the last one.
    let back = last + 47 * 60;
    let resolved = run(&mut st, |p| step_offline(&r, p, back, back + 20)).unwrap();
    assert_eq!(resolved.title, "Датчик молчит: прошло");
    assert_eq!(resolved.message, "Снова на связи, молчал 47 минут");
    assert_eq!(resolved.priority, Priority::Quiet);
    assert_eq!(st.unwrap().state, AlertState::Ok);
}

#[test]
fn missing_full_incident_ignores_silence() {
    let r = Rule {
        metric: Some("pm2_5_mass".into()),
        hold_s: 600,
        title: "Сенсор частиц не отвечает".into(),
        priority: Priority::Quiet,
        ..rule(RuleKind::Missing)
    };
    let mut st: Option<RuleState> = None;
    let first_seen = T0 - 3600;
    let seen = T0; // last sample with pm2_5_mass
                   // Present recently: nothing.
    assert_eq!(
        step_missing(
            &r,
            None,
            first_seen,
            seen + 500,
            seen + 500,
            Some(seen),
            seen + 510
        ),
        Step::default()
    );

    let now = seen + 12 * 60;
    let fired = run(&mut st, |p| {
        step_missing(&r, p, first_seen, now - 10, now - 10, Some(seen), now)
    })
    .unwrap();
    assert_eq!(
        fired.message,
        "Метрики pm2_5_mass нет в пакетах уже 12 минут"
    );
    assert_eq!(fired.value, Some(720.0));

    // Device goes silent while the metric is missing: nothing, in either state.
    assert_eq!(
        step_missing(
            &r,
            st.as_ref(),
            first_seen,
            now,
            now,
            Some(seen),
            now + 1800
        ),
        Step::default()
    );
    assert_eq!(
        step_missing(&r, None, first_seen, now, now + 5000, None, now + 1800),
        Step::default()
    );

    // Back with the metric, 47 minutes after it was last seen.
    let back = seen + 47 * 60;
    let resolved = run(&mut st, |p| {
        step_missing(
            &r,
            p,
            first_seen,
            back + 30,
            back + 30,
            Some(back),
            back + 40,
        )
    })
    .unwrap();
    assert_eq!(resolved.title, "Сенсор частиц не отвечает: прошло");
    assert_eq!(
        resolved.message,
        "Метрика pm2_5_mass снова в пакетах, пропадала 47 минут"
    );
    assert_eq!(st.unwrap().state, AlertState::Ok);
}

#[test]
fn durations_and_plurals() {
    let cases = [
        (59, "меньше минуты"),
        (60, "1 минуту"),
        (2 * 60, "2 минуты"),
        (5 * 60, "5 минут"),
        (11 * 60, "11 минут"),
        (21 * 60, "21 минуту"),
        (60 * 60, "1 час"),
        (90 * 60, "1 час 30 минут"),
        (3 * 3600 + 2 * 60, "3 часа 2 минуты"),
        (26 * 3600 + 59, "1 день 2 часа"),
        (111 * 86400, "111 дней"),
        (-5, "меньше минуты"),
    ];
    for (secs, want) in cases {
        assert_eq!(text::duration(secs), want, "{secs} s");
    }
}

#[test]
fn pushover_limits_by_characters() {
    let ev = NewEvent {
        kind: EventKind::Fired,
        ts: T0,
        value: None,
        title: "ж".repeat(300),
        message: "µ".repeat(2000),
        priority: Priority::High,
    };
    let msg = pushover_message(&ev);
    assert_eq!(msg.title.chars().count(), PUSHOVER_TITLE_MAX_CHARS);
    assert!(msg.title.ends_with('…'));
    assert_eq!(msg.message.chars().count(), PUSHOVER_MESSAGE_MAX_CHARS);
    assert_eq!((msg.priority, msg.timestamp), (1, T0));

    let short = NewEvent {
        title: "a".repeat(250),
        message: "ok".into(),
        ..ev
    };
    assert_eq!(pushover_message(&short).title, "a".repeat(250));
}

#[test]
fn validation_examples() {
    let input = RuleInput {
        device: None,
        kind: RuleKind::Threshold,
        metric: Some("pm2_5_mass".into()),
        op: Some(Op::Gt),
        fire_at: Some(35.0),
        clear_at: Some(25.0),
        hold_s: 300,
        title: "PM2.5 высокий".into(),
        priority: Priority::Normal,
        enabled: true,
    };
    assert_eq!(validate(&input), Ok(()));
    assert!(validate(&RuleInput {
        clear_at: Some(40.0),
        ..input.clone()
    })
    .unwrap_err()
    .starts_with("clear_at:"));
    assert!(validate(&RuleInput {
        metric: Some("pm25".into()),
        ..input.clone()
    })
    .unwrap_err()
    .starts_with("metric:"));
    assert!(validate(&RuleInput {
        title: "x".repeat(RULE_TITLE_MAX_CHARS + 1),
        ..input.clone()
    })
    .unwrap_err()
    .starts_with("title:"));
    assert_eq!(
        validate(&RuleInput {
            title: "x".repeat(RULE_TITLE_MAX_CHARS),
            ..input.clone()
        }),
        Ok(())
    );
    assert_eq!(
        RULE_TITLE_MAX_CHARS + RESOLVED_SUFFIX.chars().count(),
        PUSHOVER_TITLE_MAX_CHARS
    );

    let offline = RuleInput {
        kind: RuleKind::Offline,
        metric: None,
        op: None,
        fire_at: None,
        clear_at: None,
        hold_s: 600,
        ..input.clone()
    };
    assert_eq!(validate(&offline), Ok(()));
    assert!(validate(&RuleInput {
        hold_s: 60,
        ..offline.clone()
    })
    .unwrap_err()
    .starts_with("hold_s:"));
    assert!(validate(&RuleInput {
        fire_at: Some(1.0),
        ..offline
    })
    .unwrap_err()
    .starts_with("fire_at:"));
}

#[test]
fn applies_to_device() {
    let r = pm25_rule();
    assert!(applies(&r, 7));
    assert!(applies(
        &Rule {
            device_id: Some(7),
            ..r.clone()
        },
        7
    ));
    assert!(!applies(
        &Rule {
            device_id: Some(8),
            ..r.clone()
        },
        7
    ));
    assert!(!applies(
        &Rule {
            enabled: false,
            ..r
        },
        7
    ));
}
