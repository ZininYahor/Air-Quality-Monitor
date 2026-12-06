//! Scope items 4-5: the clock rule and the times that fall back to `now`.

mod common;

use aqm_model::{MAX_CLOCK_SKEW_S, MAX_FUTURE_CLOCK_SKEW_S};
use aqm_otlp::parse;
use common::*;

/// Device second of the fixtures.
const DEVICE_S: i64 = NOW;

/// Sample time of a one-datapoint packet. `time` is the raw JSON value of
/// `timeUnixNano`; `None` leaves the field out.
fn ts_of(time: Option<&str>, now: i64) -> i64 {
    let field = time
        .map(|t| format!(r#","timeUnixNano":{t}"#))
        .unwrap_or_default();
    let point = format!(r#"{{"asDouble":1.5{field}}}"#);
    let body = packet(&[metric("pm2_5_mass", &[point])]);
    parse(body.as_bytes(), now).expect("parses").ts
}

/// Time as a JSON string of nanoseconds.
fn quoted(nanos: &str) -> String {
    format!("\"{nanos}\"")
}

#[test]
fn skew_within_bounds_keeps_device_time() {
    let device = quoted(NOW_NANOS);
    assert_eq!(MAX_CLOCK_SKEW_S, 600, "the scope is written for 600 s");
    assert_eq!(MAX_FUTURE_CLOCK_SKEW_S, 30);
    // Up to 30 s ahead (now = DEVICE_S - 30) and up to 600 s behind (now = DEVICE_S + 600).
    for now in [DEVICE_S - 30, DEVICE_S, DEVICE_S + 600] {
        assert_eq!(ts_of(Some(&device), now), DEVICE_S, "now = {now}");
    }
}

#[test]
fn skew_outside_bounds_gives_now() {
    let device = quoted(NOW_NANOS);
    // 31 s ahead (now = DEVICE_S - 31) or 601 s behind (now = DEVICE_S + 601).
    for now in [DEVICE_S - 31, DEVICE_S - 600, DEVICE_S + 601] {
        assert_eq!(ts_of(Some(&device), now), now, "now = {now}");
    }
}

#[test]
fn device_time_far_in_past_or_future_gives_now() {
    for nanos in [
        "1000000000000000000",  // 2001
        "4000000000000000000",  // 2096
        "1",                    // 0 s
        "18446744073709551615", // u64::MAX
    ] {
        assert_eq!(ts_of(Some(&quoted(nanos)), NOW), NOW, "{nanos}");
    }
}

#[test]
fn extreme_now_does_not_panic_and_gives_now() {
    for nanos in [NOW_NANOS, "1", "18446744073709551615"] {
        for now in [i64::MIN, i64::MAX] {
            assert_eq!(ts_of(Some(&quoted(nanos)), now), now, "{nanos} / {now}");
        }
    }
    // The same without any device time.
    assert_eq!(ts_of(None, i64::MIN), i64::MIN);
    assert_eq!(ts_of(None, i64::MAX), i64::MAX);
}

#[test]
fn fractional_nanoseconds_drop_the_remainder() {
    let now = 1_700_000_123;
    // Nine nines after the second: truncated, not rounded up.
    assert_eq!(
        ts_of(Some(&quoted("1700000123999999999")), now),
        1_700_000_123
    );
    assert_eq!(
        ts_of(Some(&quoted("1700000123500000000")), now),
        1_700_000_123
    );
    assert_eq!(
        ts_of(Some(&quoted("1700000123000000001")), now),
        1_700_000_123
    );
    // Exactly the next second.
    assert_eq!(
        ts_of(Some(&quoted("1700000124000000000")), now),
        1_700_000_124
    );
    // Same through a JSON number.
    assert_eq!(ts_of(Some("1700000123999999999"), now), 1_700_000_123);
}

// ---------------------------------------------------------------------------
// Times that fall back to `now`.
// ---------------------------------------------------------------------------

/// Raw JSON forms of a time that is not usable. `None` = field missing.
const BAD_TIMES: [Option<&str>; 14] = [
    None,
    Some("null"),
    Some(r#""0""#),
    Some("0"),
    Some(r#""-5""#),
    Some("-5"),
    Some(r#""-99999999999999999999""#),
    Some(r#""abc""#),
    Some(r#""""#),
    Some("true"),
    Some("[1]"),
    Some(r#"{"a":1}"#),
    Some(r#""1.7e9 s""#),
    Some("-1700000000000000000"),
];

#[test]
fn unusable_times_give_now() {
    for time in BAD_TIMES {
        assert_eq!(ts_of(time, NOW), NOW, "{time:?}");
    }
}

#[test]
fn time_above_u64_range_gives_now() {
    assert_eq!(ts_of(Some(r#""99999999999999999999""#), NOW), NOW);
    assert_eq!(ts_of(Some("99999999999999999999"), NOW), NOW);
}

/// First datapoint (metric A) with `first`, second datapoint (metric B) with
/// a good time 100 s before `NOW`.
fn ts_first_bad_second_good(first: Option<&str>) -> i64 {
    let field = first
        .map(|t| format!(r#","timeUnixNano":{t}"#))
        .unwrap_or_default();
    let a = metric(
        "temperature_celsius",
        &[format!(r#"{{"asDouble":1{field}}}"#)],
    );
    let b = metric("humidity_percent", &[dp_at("2", "1796126300000000000")]);
    let body = packet(&[a, b]);
    parse(body.as_bytes(), NOW).expect("parses").ts
}

#[test]
fn bad_time_on_first_datapoint_then_good_time_uses_the_second() {
    for time in BAD_TIMES {
        assert_eq!(ts_first_bad_second_good(time), NOW - 100, "{time:?}");
    }
}

#[test]
fn time_above_u64_range_on_first_datapoint_counts_as_a_far_time() {
    // The author's doc: the sample time is the first non-zero timeUnixNano of
    // the stored datapoints. An overflowing time is non-zero, so it is the
    // device time, and it fails the skew check: the result is `now`, not the
    // second datapoint's time.
    assert_eq!(
        ts_first_bad_second_good(Some(r#""99999999999999999999""#)),
        NOW
    );
    assert_eq!(ts_first_bad_second_good(Some("99999999999999999999")), NOW);
}

#[test]
fn time_as_json_number_is_accepted() {
    assert_eq!(ts_of(Some("1796126400000000000"), NOW), NOW);
    let near = NOW + 300;
    assert_eq!(ts_of(Some("1796126400000000000"), near), NOW);
}

#[test]
fn time_comes_from_stored_datapoints_only() {
    // A datapoint without a value is not stored: its time is ignored.
    let skipped = metric(
        "temperature_celsius",
        &[dp_at("null", "1796126350000000000")],
    );
    let stored = metric("humidity_percent", &[dp_at("2", "1796126300000000000")]);
    let b = parse(packet(&[skipped, stored]).as_bytes(), NOW).unwrap();
    assert_eq!(b.ts, NOW - 100);

    // A second value for a metric already stored is not stored either.
    let first = metric("humidity_percent", &[r#"{"asDouble":2}"#.to_owned()]);
    let duplicate = metric("humidity_percent", &[dp_at("3", "1796126350000000000")]);
    let other = metric("pm2_5_mass", &[dp_at("4", "1796126300000000000")]);
    let b = parse(packet(&[first, duplicate, other]).as_bytes(), NOW).unwrap();
    assert_eq!(b.ts, NOW - 100);
}
