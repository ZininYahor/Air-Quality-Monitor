//! Scope item 6: the forms a datapoint value may take.

mod common;

use common::*;

/// Value of `pm2_5_mass` for a datapoint made of `fields` (raw JSON members,
/// for example `"asDouble":1.5`). A good `temperature_celsius` rides along, so
/// the packet always parses and "absent" cannot be confused with an error.
fn pm25(fields: &str) -> Option<f64> {
    let point = format!(r#"{{{fields},"timeUnixNano":"{NOW_NANOS}"}}"#);
    let body = packet(&[
        simple("temperature_celsius", "20"),
        metric("pm2_5_mass", &[point]),
    ]);
    let batch = ok(&body);
    assert_eq!(value(&batch, "temperature_celsius"), Some(20.0));
    assert!(batch.extra.is_empty(), "no stray extra for {fields}");
    value(&batch, "pm2_5_mass")
}

#[test]
fn as_double_forms() {
    let cases = [
        (r#""asDouble":1.5"#, 1.5),
        (r#""asDouble":-0.25"#, -0.25),
        (r#""asDouble":7"#, 7.0),
        (r#""asDouble":0"#, 0.0),
        (r#""asDouble":1e2"#, 100.0),
        (r#""asDouble":"-61.5""#, -61.5),
        (r#""asDouble":"-60""#, -60.0),
        (r#""asDouble":"12""#, 12.0),
        (r#""asDouble":"1e2""#, 100.0),
    ];
    for (fields, want) in cases {
        assert_eq!(pm25(fields), Some(want), "{fields}");
    }
}

#[test]
fn as_int_forms() {
    let cases = [
        (r#""asInt":"42""#, 42.0),
        (r#""asInt":42"#, 42.0),
        (r#""asInt":"-5""#, -5.0),
        (r#""asInt":-5"#, -5.0),
        (r#""asInt":"0""#, 0.0),
    ];
    for (fields, want) in cases {
        assert_eq!(pm25(fields), Some(want), "{fields}");
    }
}

#[test]
fn as_double_wins_over_as_int() {
    assert_eq!(pm25(r#""asDouble":1.5,"asInt":"9""#), Some(1.5));
    assert_eq!(pm25(r#""asInt":"9","asDouble":1.5"#), Some(1.5));
    assert_eq!(pm25(r#""asDouble":"1.5","asInt":9"#), Some(1.5));
    // A zero is a usable value, not "missing".
    assert_eq!(pm25(r#""asDouble":0,"asInt":5"#), Some(0.0));
}

#[test]
fn unusable_as_double_falls_back_to_as_int() {
    assert_eq!(pm25(r#""asDouble":null,"asInt":"5""#), Some(5.0));
    assert_eq!(pm25(r#""asDouble":"NaN","asInt":3"#), Some(3.0));
    assert_eq!(pm25(r#""asDouble":"abc","asInt":"-7""#), Some(-7.0));
}

/// Raw JSON values that are not a usable number.
const UNUSABLE: [&str; 14] = [
    "null",
    r#""NaN""#,
    r#""Infinity""#,
    r#""-Infinity""#,
    r#""1e999""#,
    r#""-1e999""#,
    r#""abc""#,
    "true",
    "false",
    "[1]",
    "[]",
    r#"{"a":1}"#,
    "{}",
    r#""""#,
];

#[test]
fn unusable_as_double_is_absent() {
    for raw in UNUSABLE {
        assert_eq!(pm25(&format!(r#""asDouble":{raw}"#)), None, "{raw}");
    }
}

#[test]
fn unusable_as_int_is_absent() {
    for raw in UNUSABLE {
        assert_eq!(pm25(&format!(r#""asInt":{raw}"#)), None, "{raw}");
    }
}

#[test]
fn no_value_field_is_absent() {
    assert_eq!(pm25(r#""attributes":[]"#), None);
}

#[test]
fn flag_one_makes_the_value_absent() {
    assert_eq!(pm25(r#""asDouble":1.5,"flags":1"#), None);
    assert_eq!(pm25(r#""asInt":"5","flags":1"#), None);
    assert_eq!(pm25(r#""flags":1,"asDouble":1.5"#), None);
    assert_eq!(pm25(r#""asDouble":1.5,"flags":"1""#), None);
    // The flag is a bit mask; bit 0 is "no recorded value".
    assert_eq!(pm25(r#""asDouble":1.5,"flags":3"#), None);
}

#[test]
fn flags_zero_two_or_unusable_keep_the_value() {
    assert_eq!(pm25(r#""asDouble":1.5,"flags":0"#), Some(1.5));
    assert_eq!(pm25(r#""asDouble":1.5,"flags":2"#), Some(1.5));
    assert_eq!(pm25(r#""asDouble":1.5,"flags":null"#), Some(1.5));
    assert_eq!(pm25(r#""asDouble":1.5,"flags":"abc""#), Some(1.5));
}
