//! Scope item 12: errors.

mod common;

use aqm_otlp::{parse, ParseError};
use common::*;

fn is_malformed(body: &[u8]) -> bool {
    matches!(parse(body, NOW), Err(ParseError::Malformed(_)))
}

#[test]
fn malformed_bodies() {
    let truncated = &FULL[..FULL.len() / 2];
    let bom_then_json: Vec<u8> = [&[0xEF, 0xBB, 0xBF][..], b"{}"].concat();
    let cases: Vec<(&str, &[u8])> = vec![
        ("empty body", b""),
        ("whitespace only", b"  \n"),
        ("not json", b"not json"),
        ("truncated packet", truncated),
        ("truncated by one byte", &FULL[..FULL.len() - 1]),
        ("resourceMetrics is a number", br#"{"resourceMetrics":5}"#),
        ("resourceMetrics is a string", br#"{"resourceMetrics":"x"}"#),
        ("resourceMetrics is an object", br#"{"resourceMetrics":{}}"#),
        ("null element in resourceMetrics", br#"{"resourceMetrics":[null]}"#),
        (
            "duplicate resourceMetrics key",
            br#"{"resourceMetrics":[],"resourceMetrics":[]}"#,
        ),
        (
            "duplicate asDouble key",
            br#"{"resourceMetrics":[{"scopeMetrics":[{"metrics":[{"name":"pm2_5_mass","gauge":{"dataPoints":[{"asDouble":1,"asDouble":2}]}}]}]}]}"#,
        ),
        ("leading BOM", &bom_then_json),
        ("bare 1e999 as the body", b"1e999"),
        (
            "bare 1e999 as a value",
            br#"{"resourceMetrics":[{"scopeMetrics":[{"metrics":[{"name":"pm2_5_mass","gauge":{"dataPoints":[{"asDouble":1e999}]}}]}]}]}"#,
        ),
        ("trailing garbage", b"{} x"),
        ("two documents", b"{}{}"),
        ("invalid UTF-8", b"\xff\xfe{}"),
        ("resource is a number", br#"{"resourceMetrics":[{"resource":5}]}"#),
        ("scopeMetrics is a string", br#"{"resourceMetrics":[{"scopeMetrics":"x"}]}"#),
        (
            "null element in scopeMetrics",
            br#"{"resourceMetrics":[{"scopeMetrics":[null]}]}"#,
        ),
        (
            "metrics is an object",
            br#"{"resourceMetrics":[{"scopeMetrics":[{"metrics":{}}]}]}"#,
        ),
        (
            "name is a number",
            br#"{"resourceMetrics":[{"scopeMetrics":[{"metrics":[{"name":5}]}]}]}"#,
        ),
        (
            "dataPoints is a number",
            br#"{"resourceMetrics":[{"scopeMetrics":[{"metrics":[{"name":"x","gauge":{"dataPoints":5}}]}]}]}"#,
        ),
        (
            "attributes is a string",
            br#"{"resourceMetrics":[{"scopeMetrics":[{"metrics":[{"name":"x","gauge":{"dataPoints":[{"attributes":"a","asDouble":1}]}}]}]}]}"#,
        ),
    ];
    for (label, body) in cases {
        let result = parse(body, NOW);
        assert!(
            matches!(result, Err(ParseError::Malformed(_))),
            "{label}: {result:?}"
        );
    }
}

#[test]
fn malformed_message_names_the_position() {
    // The caller logs this text; serde_json's own wording is not pinned, only
    // that it says where the body went wrong.
    for body in [&b""[..], b"not json", br#"{"resourceMetrics":5}"#] {
        match parse(body, NOW) {
            Err(ParseError::Malformed(reason)) => {
                assert!(reason.contains("line"), "{reason}");
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn malformed_is_not_confused_with_no_values() {
    assert!(is_malformed(b"not json"));
    assert_ne!(parse(b"not json", NOW), Err(ParseError::NoValues));
}

#[test]
fn bodies_without_any_value() {
    let all_unusable = packet(&[
        simple("temperature_celsius", "null"),
        simple("humidity_percent", r#""NaN""#),
        simple("pm2_5_mass", r#""abc""#),
        metric("pm10_mass", &[r#"{"asDouble":1.5,"flags":1}"#.to_owned()]),
        simple("co2_ppm", "null"),
        metric("voc_index", &[r#"{"asInt":"5","flags":1}"#.to_owned()]),
        metric("no_value_field", &[r#"{"timeUnixNano":"1"}"#.to_owned()]),
        simple("infinite", r#""Infinity""#),
    ]);
    let nameless = r#"{"gauge":{"dataPoints":[{"asDouble":1}]}}"#.to_owned();
    let empty_name = r#"{"name":"","gauge":{"dataPoints":[{"asDouble":1}]}}"#.to_owned();
    let null_name = r#"{"name":null,"gauge":{"dataPoints":[{"asDouble":1}]}}"#.to_owned();
    let no_points = r#"{"name":"pm2_5_mass"}"#.to_owned();
    let all_null_value = packet(&[simple("pm2_5_mass", "null")]);
    let names_only = packet(&[nameless, empty_name, null_name, no_points]);

    let bodies: Vec<(&str, String)> = vec![
        ("empty object", "{}".to_owned()),
        ("empty array", "[]".to_owned()),
        ("unknown field only", r#"{"foo":1}"#.to_owned()),
        (
            "empty resourceMetrics",
            r#"{"resourceMetrics":[]}"#.to_owned(),
        ),
        ("empty element", r#"{"resourceMetrics":[{}]}"#.to_owned()),
        (
            "empty scope",
            r#"{"resourceMetrics":[{"scopeMetrics":[{}]}]}"#.to_owned(),
        ),
        ("one null value", all_null_value),
        ("every value null or flagged", all_unusable),
        ("metrics without a usable name", names_only),
    ];
    for (label, body) in bodies {
        assert_eq!(try_parse(&body), Err(ParseError::NoValues), "{label}");
    }
}

#[test]
fn nameless_metrics_do_not_disturb_the_rest() {
    let body = packet(&[
        r#"{"gauge":{"dataPoints":[{"asDouble":1}]}}"#.to_owned(),
        r#"{"name":"","gauge":{"dataPoints":[{"asDouble":2}]}}"#.to_owned(),
        good_metric(),
    ]);
    let batch = ok(&body);
    assert_eq!(value(&batch, "pm2_5_mass"), Some(2.5));
    assert!(batch.extra.is_empty());
}

#[test]
fn display_texts_differ_and_are_not_empty() {
    let malformed = ParseError::Malformed("expected value at line 1 column 1".to_owned());
    let no_values = ParseError::NoValues;
    let a = malformed.to_string();
    let b = no_values.to_string();
    assert!(!a.is_empty());
    assert!(!b.is_empty());
    assert_ne!(a, b);
    // The parser's message is part of the text the caller logs.
    assert!(a.contains("expected value at line 1 column 1"), "{a}");

    // Even an empty reason leaves a text, and it still differs.
    let bare = ParseError::Malformed(String::new()).to_string();
    assert!(!bare.is_empty());
    assert_ne!(bare, b);

    // Texts from real errors.
    let real = parse(b"not json", NOW).unwrap_err().to_string();
    let none = parse(b"{}", NOW).unwrap_err().to_string();
    assert_ne!(real, none);
    assert!(!real.is_empty() && !none.is_empty());
}

#[test]
fn parse_error_is_a_standard_error() {
    let error: Box<dyn std::error::Error> = Box::new(ParseError::NoValues);
    assert!(!error.to_string().is_empty());

    let e = ParseError::Malformed("x".to_owned());
    assert_eq!(e.clone(), e);
    assert_ne!(e, ParseError::NoValues);
    assert!(format!("{e:?}").contains("Malformed"));
}
