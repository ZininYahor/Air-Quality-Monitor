//! The private duration and number formatters, tested through event messages.

mod common;

use aqm_alerts::{step_offline, step_threshold};
use aqm_model::{Op, Rule, RuleKind, METRICS};
use common::*;

/// Seconds -> the duration text the scope specifies.
const DURATIONS: &[(i64, &str)] = &[
    (0, "меньше минуты"),
    (59, "меньше минуты"),
    (-5, "меньше минуты"),
    (60, "1 минуту"),
    (120, "2 минуты"),
    (660, "11 минут"),
    (840, "14 минут"),
    (1260, "21 минуту"),
    (3600, "1 час"),
    (3660, "1 час 1 минуту"),
    (7200, "2 часа"),
    (75600, "21 час"),
    (86400, "1 день"),
    (88200, "1 день"),
    (950400, "11 дней"),
    (1814400, "21 день"),
    (9590400, "111 дней"),
];

/// More plural forms and the round-down rule (not in the scope's table).
const MORE_DURATIONS: &[(i64, &str)] = &[
    (119, "1 минуту"),
    (300, "5 минут"),
    (22 * 60, "22 минуты"),
    (3599, "59 минут"),
    (6660, "1 час 51 минуту"),
    (6720, "1 час 52 минуты"),
    (5 * 3600, "5 часов"),
    (12 * 3600, "12 часов"),
    (86399, "23 часа 59 минут"),
    (90_000, "1 день 1 час"),
    (273_600, "3 дня 4 часа"),
    (22 * 86400 + 5 * 3600, "22 дня 5 часов"),
];

fn all_durations() -> impl Iterator<Item = &'static (i64, &'static str)> {
    DURATIONS.iter().chain(MORE_DURATIONS)
}

/// A `gt` rule on `metric` that every value from -1e9 up is bad for, with no hold.
fn always_bad(metric: &str) -> Rule {
    Rule {
        metric: Some(metric.into()),
        op: Some(Op::Gt),
        fire_at: Some(-1e9),
        clear_at: None,
        hold_s: 0,
        title: "t".into(),
        ..rule(RuleKind::Threshold)
    }
}

/// The text of a value as a `fired` message shows it.
fn shown(metric: &str, v: f64) -> String {
    let step = step_threshold(&always_bad(metric), None, Some(v), T0);
    event_of(&step).message.clone()
}

// ---------------------------------------------------------------------------
// Durations
// ---------------------------------------------------------------------------

#[test]
fn durations_in_resolved_message() {
    // hold_s = 0: a firing row resolves on the first normal packet; D = now - fired_at.
    let r = Rule {
        hold_s: 0,
        ..pm25_rule()
    };
    let value = format!("20,0 {}", unit("pm2_5_mass"));
    for &(secs, want) in all_durations() {
        let prev = firing(T0, T0);
        let got = step_threshold(&r, Some(&prev), Some(20.0), T0 + secs);
        assert_eq!(
            event_of(&got).message,
            format!("Сейчас {value}, длилось {want}"),
            "{secs} s"
        );
    }
}

#[test]
fn durations_in_fired_message() {
    // D = now - since of the pending row; hold_s = 60 lets every duration from 60 s fire.
    let r = Rule {
        hold_s: 60,
        ..pm25_rule()
    };
    let value = format!("40,0 {}", unit("pm2_5_mass"));
    for &(secs, want) in all_durations().filter(|(s, _)| *s >= 60) {
        let got = step_threshold(&r, Some(&pending(T0)), Some(40.0), T0 + secs);
        assert_eq!(
            event_of(&got).message,
            format!("{value}, держится {want}"),
            "{secs} s"
        );
    }
}

#[test]
fn durations_in_offline_message() {
    // hold_s = 150 (the minimum) lets every silence above 150 s fire.
    let r = Rule {
        hold_s: 150,
        ..offline_rule()
    };
    for &(secs, want) in all_durations().filter(|(s, _)| *s > 150) {
        let got = step_offline(&r, None, T0, T0 + secs);
        assert_eq!(
            event_of(&got).message,
            format!("Последний пакет {want} назад"),
            "{secs} s"
        );
    }
}

#[test]
fn durations_in_offline_resolved_message() {
    // Fired with last_seen = T0; the first packet after the silence is at T0 + secs,
    // so the silence is exactly `secs`.
    let r = Rule {
        hold_s: 150,
        ..offline_rule()
    };
    let fired = step_offline(&r, None, T0, T0 + 151);
    for &(secs, want) in all_durations().filter(|(s, _)| *s >= 0) {
        let back = T0 + secs;
        let got = step_offline(&r, fired.state.as_ref(), back, back);
        assert_eq!(
            event_of(&got).message,
            format!("Снова на связи, молчал {want}"),
            "{secs} s"
        );
    }
}

// ---------------------------------------------------------------------------
// Numbers
// ---------------------------------------------------------------------------

#[test]
fn numbers_from_the_scope() {
    // A minus in front of a rounded zero is dropped.
    assert_eq!(
        shown("temperature_celsius", -0.04),
        format!("0,0 {}", unit("temperature_celsius"))
    );
    assert_eq!(
        shown("wifi_rssi", -67.0),
        format!("-67 {}", unit("wifi_rssi"))
    );
    assert_eq!(
        shown("heap_free", 123_456.0),
        format!("123456 {}", unit("heap_free"))
    );
    assert_eq!(
        shown("typical_particle_size", 0.523),
        format!("0,52 {}", unit("typical_particle_size"))
    );
    // A metric without a unit: just the number, no trailing space.
    assert_eq!(unit("sps30_device_status"), "");
    assert_eq!(shown("sps30_device_status", 3.0), "3");
}

#[test]
fn numbers_use_a_decimal_comma_and_no_digit_grouping() {
    assert_eq!(
        shown("pm2_5_mass", 48.2),
        format!("48,2 {}", unit("pm2_5_mass"))
    );
    assert_eq!(
        shown("humidity_percent", 45.5),
        format!("45,5 {}", unit("humidity_percent"))
    );
    assert_eq!(
        shown("pm2_5_mass", 1234.56),
        format!("1234,6 {}", unit("pm2_5_mass"))
    );
    assert_eq!(
        shown("heap_free", 1_234_567.0),
        format!("1234567 {}", unit("heap_free"))
    );
    for message in [shown("pm2_5_mass", 48.2), shown("heap_free", 1_234_567.0)] {
        assert!(!message.contains('.'), "{message}");
    }
}

#[test]
fn negative_values_keep_their_sign_unless_they_round_to_zero() {
    let temp = unit("temperature_celsius");
    assert_eq!(shown("temperature_celsius", -3.04), format!("-3,0 {temp}"));
    assert_eq!(shown("temperature_celsius", -0.06), format!("-0,1 {temp}"));
    assert_eq!(shown("temperature_celsius", -0.0), format!("0,0 {temp}"));
    // Whole-number metrics.
    assert_eq!(shown("wifi_rssi", -0.4), format!("0 {}", unit("wifi_rssi")));
    assert_eq!(
        shown("wifi_rssi", -1.0),
        format!("-1 {}", unit("wifi_rssi"))
    );
}

#[test]
fn decimals_follow_the_metric() {
    // 1234.56: one place for most metrics, two for the particle size, none for counters.
    for metric in METRICS {
        let want_number = match metric {
            "typical_particle_size" => "1234,56",
            "sps30_fan_cleaning_age"
            | "sps30_device_status"
            | "case_fan_speed"
            | "wifi_rssi"
            | "heap_free" => "1235",
            _ => "1234,6",
        };
        let want = match unit(metric) {
            "" => want_number.to_owned(),
            u => format!("{want_number} {u}"),
        };
        assert_eq!(shown(metric, 1234.56), want, "{metric}");
    }
}

// ---------------------------------------------------------------------------
// Reference texts from the design
// ---------------------------------------------------------------------------

#[test]
fn reference_texts_of_a_threshold_incident() {
    let r = pm25_rule();
    let u = unit("pm2_5_mass");
    let mut sim = Sim::default();

    sim.apply(|p| step_threshold(&r, p, Some(40.0), T0));
    sim.apply(|p| step_threshold(&r, p, Some(48.2), T0 + 300));
    // Normal from T0 + 1000; resolved 42 minutes after the alert fired.
    sim.apply(|p| step_threshold(&r, p, Some(12.0), T0 + 1000));
    sim.apply(|p| step_threshold(&r, p, Some(11.3), T0 + 300 + 42 * 60));

    assert_eq!(sim.events.len(), 2);
    assert_eq!(sim.events[0].message, format!("48,2 {u}, держится 5 минут"));
    assert_eq!(
        sim.events[1].message,
        format!("Сейчас 11,3 {u}, длилось 42 минуты")
    );
}

#[test]
fn reference_texts_of_an_offline_incident() {
    let r = offline_rule();
    let mut sim = Sim::default();
    let last_seen = T0;

    sim.apply(|p| step_offline(&r, p, last_seen, last_seen + 12 * 60));
    assert_eq!(sim.events[0].message, "Последний пакет 12 минут назад");

    let back = last_seen + 47 * 60;
    sim.apply(|p| step_offline(&r, p, back, back));
    assert_eq!(sim.events[1].message, "Снова на связи, молчал 47 минут");
}
