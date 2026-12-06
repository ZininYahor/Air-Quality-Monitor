//! Scope item 11: order and output of `extra` and `extra_json`.

mod common;

use aqm_model::Batch;
use aqm_otlp::{extra_json, parse};
use common::*;
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use std::fmt;

/// A JSON object read as ordered pairs (a `Value` map would sort the keys).
struct Pairs(Vec<(String, f64)>);

impl<'de> Deserialize<'de> for Pairs {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Pairs;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object of numbers")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Pairs, A::Error> {
                let mut pairs = Vec::new();
                while let Some(entry) = map.next_entry::<String, f64>()? {
                    pairs.push(entry);
                }
                Ok(Pairs(pairs))
            }
        }
        deserializer.deserialize_map(V)
    }
}

/// A parsed batch whose `extra` is replaced by `pairs`.
fn batch_with(pairs: &[(&str, f64)]) -> Batch {
    let mut batch = parse(FULL, NOW).expect("full packet parses");
    batch.extra = pairs.iter().map(|(n, v)| ((*n).to_owned(), *v)).collect();
    batch
}

fn assert_round_trip(batch: &Batch) {
    let text = extra_json(batch).expect("extra is not empty");
    let back: Pairs = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text}"));
    assert_eq!(back.0, batch.extra, "{text}");
    // As a sorted map too, for a reader that does not keep the order.
    let map: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(map.as_object().unwrap().len(), batch.extra.len(), "{text}");
}

#[test]
fn extra_keeps_packet_order() {
    let batch = ok(&packet(&[
        simple("zeta_ppm", "1.5"),
        simple("pm2_5_mass", "2.5"),
        simple("alpha_ppm", "2"),
        simple("mid_ppm", "-3.25"),
    ]));
    let names: Vec<&str> = batch.extra.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["zeta_ppm", "alpha_ppm", "mid_ppm"]);
    assert_eq!(
        extra_json(&batch).as_deref(),
        Some(r#"{"zeta_ppm":1.5,"alpha_ppm":2.0,"mid_ppm":-3.25}"#)
    );
}

#[test]
fn extra_order_follows_resources_and_scopes() {
    let body = wrap(&[
        rm(
            &resource("1.0.0"),
            &[scope(&[simple("b", "1")]), scope(&[simple("a", "2")])],
        ),
        rm(&resource("1.0.0"), &[scope(&[simple("c", "3")])]),
    ]);
    let batch = ok(&body);
    assert_eq!(
        extra_json(&batch).as_deref(),
        Some(r#"{"b":1.0,"a":2.0,"c":3.0}"#)
    );
}

#[test]
fn quotes_in_names_are_escaped() {
    let batch = ok(&packet(&[simple(r#"n\"q"#, "1")]));
    assert_eq!(batch.extra, vec![("n\"q".to_owned(), 1.0)]);
    assert_eq!(extra_json(&batch).as_deref(), Some(r#"{"n\"q":1.0}"#));
    assert_round_trip(&batch);
}

#[test]
fn backslashes_and_control_characters_are_escaped() {
    let batch = ok(&packet(&[
        simple(r"a\\b", "1"),
        simple(r"line\nbreak", "2"),
        simple(r"ctl\u0001x", "3"),
    ]));
    assert_eq!(batch.extra[0].0, "a\\b");
    assert_eq!(batch.extra[1].0, "line\nbreak");
    assert_eq!(batch.extra[2].0, "ctl\u{1}x");
    assert_round_trip(&batch);
}

#[test]
fn json_round_trips_to_the_same_pairs() {
    let batch = batch_with(&[
        ("co2_ppm", 612.0),
        ("n\"q", 0.1),
        ("back\\slash", -2.5),
        ("new\nline\ttab", 1e-7),
        ("ctl\u{1}\u{1f}", 123_456_789.125),
        ("café", 1e300),
        ("日本語", -1e-300),
        ("emoji😀", 0.0),
        ("with space", 1.0),
        ("", 5.0),
    ]);
    assert_round_trip(&batch);
}

#[test]
fn json_round_trips_through_parse() {
    // Many unknown metrics in a "reverse" order, through the whole parser.
    let metrics: Vec<String> = (0..50)
        .rev()
        .map(|i| simple(&format!("m{i:02}\\\"x"), &format!("{i}.25")))
        .collect();
    let batch = ok(&packet(&metrics));
    assert_eq!(batch.extra.len(), 50);
    assert_eq!(batch.extra[0].0, "m49\"x");
    assert_eq!(batch.extra[49], ("m00\"x".to_owned(), 0.25));
    assert_round_trip(&batch);
}

#[test]
fn single_pair_text() {
    let batch = batch_with(&[("co2_ppm", 612.0)]);
    assert_eq!(extra_json(&batch).as_deref(), Some(r#"{"co2_ppm":612.0}"#));
}

#[test]
fn empty_extra_gives_none() {
    for fixture in [FULL, GOLDEN] {
        let batch = parse(fixture, NOW).unwrap();
        assert!(batch.extra.is_empty());
        assert_eq!(extra_json(&batch), None);
    }
    assert_eq!(extra_json(&batch_with(&[])), None);
}
