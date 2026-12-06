//! Scope item 13: no panic, whatever the input.

mod common;

use aqm_model::{Batch, MAX_BODY_BYTES, MAX_CLOCK_SKEW_S};
use aqm_otlp::{extra_json, parse, ParseError};
use common::*;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// What every accepted batch must satisfy, however odd the packet was.
fn check_batch(batch: &Batch) {
    assert!(!batch.device_key.is_empty());
    assert!(batch.values.iter().flatten().all(|v| v.is_finite()));
    assert!(batch
        .extra
        .iter()
        .all(|(n, v)| !n.is_empty() && v.is_finite()));
    let mut names: Vec<&str> = batch.extra.iter().map(|(n, _)| n.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), batch.extra.len(), "extra names are unique");
    assert!(batch.values.iter().any(Option::is_some) || !batch.extra.is_empty());
    assert!(
        (batch.ts - NOW).abs() <= MAX_CLOCK_SKEW_S,
        "ts = {}",
        batch.ts
    );
    assert_eq!(extra_json(batch).is_none(), batch.extra.is_empty());
}

/// Parses without letting a panic escape unexplained.
fn parse_checked(body: &[u8], what: &str) -> Result<Batch, ParseError> {
    let result = catch_unwind(AssertUnwindSafe(|| parse(body, NOW)))
        .unwrap_or_else(|_| panic!("parse panicked: {what}"));
    if let Ok(batch) = &result {
        check_batch(batch);
    }
    result
}

const FIXTURES: [(&str, &[u8]); 3] = [
    ("full", FULL),
    ("null values", NULL_VALUES),
    ("golden", GOLDEN),
];

// ---------------------------------------------------------------------------
// Prefixes.
// ---------------------------------------------------------------------------

#[test]
fn every_prefix_of_every_fixture_is_handled() {
    for (name, body) in FIXTURES {
        for len in 0..body.len() {
            let result = parse_checked(&body[..len], &format!("{name} prefix {len}"));
            // A strict prefix of a JSON object is never a complete document.
            assert!(
                matches!(result, Err(ParseError::Malformed(_))),
                "{name} prefix {len}: {result:?}"
            );
        }
        assert!(parse_checked(body, name).is_ok(), "{name} whole");
    }
}

// ---------------------------------------------------------------------------
// Random byte flips with a seeded xorshift.
// ---------------------------------------------------------------------------

struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Bytes that change the shape of a JSON text when they replace another.
const STRUCTURAL: &[u8] = b"{}[]\",:0123456789-+.eEnultrfas\\/ \n";

#[test]
fn random_byte_flips_do_not_panic() {
    let mut rng = XorShift(0x9E37_79B9_7F4A_7C15);
    let mut accepted = 0usize;
    let mut refused = 0usize;
    for (name, original) in FIXTURES {
        for round in 0..2_000u32 {
            let mut body = original.to_vec();
            for _ in 0..1 + rng.below(4) {
                let at = rng.below(body.len());
                body[at] = if rng.next().is_multiple_of(2) {
                    rng.next() as u8
                } else {
                    STRUCTURAL[rng.below(STRUCTURAL.len())]
                };
            }
            // Every fifth round also cuts the body short.
            if round.is_multiple_of(5) {
                let keep = rng.below(body.len() + 1);
                body.truncate(keep);
            }
            match parse_checked(&body, &format!("{name} round {round}: {body:?}")) {
                Ok(_) => accepted += 1,
                Err(_) => refused += 1,
            }
        }
    }
    // Both outcomes must occur, or the mutation is not exercising the parser.
    assert!(
        accepted > 0 && refused > 0,
        "{accepted} accepted, {refused} refused"
    );
}

#[test]
fn random_garbage_does_not_panic() {
    let mut rng = XorShift(0x1234_5678_9ABC_DEF1);
    for round in 0..2_000 {
        let len = rng.below(300);
        let body: Vec<u8> = (0..len)
            .map(|_| STRUCTURAL[rng.below(STRUCTURAL.len())])
            .collect();
        let result = parse_checked(&body, &format!("garbage round {round}"));
        assert!(result.is_err(), "garbage parsed as a packet: {result:?}");
    }
}

// ---------------------------------------------------------------------------
// Deep nesting.
// ---------------------------------------------------------------------------

const DEPTH: usize = 100_000;

fn deep_arrays() -> String {
    format!("{}{}", "[".repeat(DEPTH), "]".repeat(DEPTH))
}

fn deep_objects() -> String {
    format!("{}null{}", r#"{"a":"#.repeat(DEPTH), "}".repeat(DEPTH))
}

// The scope asks for no panic and no stack overflow only; whether serde_json
// accepts or refuses such a body is its own business, so the result is not
// pinned (only the invariants of `parse_checked`).

#[test]
fn deep_nesting_in_an_unknown_field_does_not_panic() {
    for deep in [deep_arrays(), deep_objects()] {
        let bodies = [
            format!(r#"{{"unknown":{deep}}}"#),
            format!(r#"{{"resourceMetrics":[{{"unknown":{deep}}}]}}"#),
            // Next to a usable value.
            packet(&[format!(
                r#"{{"name":"pm2_5_mass","unknown":{deep},"gauge":{{"dataPoints":[{{"asDouble":1}}]}}}}"#
            )]),
            // In an unknown field of a datapoint.
            packet(&[format!(
                r#"{{"name":"pm2_5_mass","gauge":{{"dataPoints":[{{"asDouble":1,"unknown":{deep}}}]}}}}"#
            )]),
        ];
        for body in bodies {
            let _ = parse_checked(body.as_bytes(), "deep unknown field");
        }
    }
}

#[test]
fn deep_nesting_inside_as_double_does_not_panic() {
    for deep in [deep_arrays(), deep_objects()] {
        // Each numeric field in turn holds the deep value; another field
        // carries a usable value where the deep one is not the value itself.
        for (field, other) in [
            ("asDouble", r#""asInt":7"#),
            ("asInt", r#""asDouble":1"#),
            ("timeUnixNano", r#""asDouble":1"#),
            ("flags", r#""asDouble":1"#),
        ] {
            let body = packet(&[format!(
                r#"{{"name":"pm2_5_mass","gauge":{{"dataPoints":[{{"{field}":{deep},{other}}}]}}}}"#
            )]);
            let _ = parse_checked(body.as_bytes(), field);
        }
        // As the only value: nothing usable, never a panic.
        let body = packet(&[format!(
            r#"{{"name":"pm2_5_mass","gauge":{{"dataPoints":[{{"asDouble":{deep}}}]}}}}"#
        )]);
        let result = parse_checked(body.as_bytes(), "asDouble only");
        assert!(result.is_err(), "{result:?}");
    }
}

#[test]
fn the_whole_body_nested_deeply_does_not_panic() {
    for deep in [deep_arrays(), deep_objects()] {
        let result = parse_checked(deep.as_bytes(), "deep body");
        assert!(result.is_err(), "{result:?}");
    }
}

#[test]
fn moderate_nesting_in_an_unknown_field_is_accepted() {
    let deep = format!("{}{}", "[".repeat(50), "]".repeat(50));
    let body = packet(&[format!(
        r#"{{"name":"pm2_5_mass","unknown":{deep},"gauge":{{"dataPoints":[{{"asDouble":1,"unknown":{deep}}}]}}}}"#
    )]);
    let batch = parse_checked(body.as_bytes(), "moderate nesting").expect("parses");
    assert_eq!(value(&batch, "pm2_5_mass"), Some(1.0));
}

// ---------------------------------------------------------------------------
// A body at the size limit.
// ---------------------------------------------------------------------------

fn unknown_metrics_body(count: usize) -> String {
    let metrics: Vec<String> = (0..count)
        .map(|i| format!(r#"{{"name":"m{i:04}","gauge":{{"dataPoints":[{{"asDouble":{i}}}]}}}}"#))
        .collect();
    packet(&metrics)
}

#[test]
fn a_64_kib_body_of_unknown_metrics_keeps_every_one() {
    const COUNT: usize = 1_100;
    let body = unknown_metrics_body(COUNT);
    // About 64 KiB, and within the size the Worker accepts.
    assert!(body.len() <= MAX_BODY_BYTES, "{} bytes", body.len());
    assert!(body.len() > 60 * 1024, "{} bytes", body.len());

    let batch = parse_checked(body.as_bytes(), "64 KiB body").expect("parses");
    assert_eq!(batch.extra.len(), COUNT);
    for (i, (name, value)) in batch.extra.iter().enumerate() {
        assert_eq!(name, &format!("m{i:04}"));
        assert_eq!(*value, i as f64);
    }
    assert_eq!(present(&batch), 0);
    assert_eq!(batch.device_key, aqm_model::DEFAULT_DEVICE_KEY);
    assert_eq!(batch.firmware.as_deref(), Some("1.0.0"));

    // The column text holds all of them as well.
    let text = extra_json(&batch).expect("extra is not empty");
    let map: serde_json::Value = serde_json::from_str(&text).expect("valid JSON");
    assert_eq!(map.as_object().expect("object").len(), COUNT);
}
