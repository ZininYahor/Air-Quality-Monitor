//! Scope items 7-8: packet structure and duplicates.

mod common;

use aqm_otlp::ParseError;
use common::*;

// ---------------------------------------------------------------------------
// Item 7: structure.
// ---------------------------------------------------------------------------

#[test]
fn several_resources_and_scopes_merge_into_one_row() {
    let body = wrap(&[
        rm(
            &resource("1.0.0"),
            &[
                scope(&[simple("temperature_celsius", "21.5")]),
                scope(&[simple("humidity_percent", "40")]),
            ],
        ),
        rm(
            &resource("2.0.0"),
            &[
                scope(&[simple("pm2_5_mass", "2.5"), simple("co2_ppm", "600")]),
                scope(&[simple("heap_free", "1000")]),
            ],
        ),
    ]);
    let batch = ok(&body);
    assert_eq!(value(&batch, "temperature_celsius"), Some(21.5));
    assert_eq!(value(&batch, "humidity_percent"), Some(40.0));
    assert_eq!(value(&batch, "pm2_5_mass"), Some(2.5));
    assert_eq!(value(&batch, "heap_free"), Some(1000.0));
    assert_eq!(present(&batch), 4);
    assert_eq!(batch.extra, vec![("co2_ppm".to_owned(), 600.0)]);
    assert_eq!(batch.firmware.as_deref(), Some("1.0.0"));
}

#[test]
fn sum_is_accepted_like_gauge() {
    let sum = format!(
        r#"{{"name":"pm2_5_mass","sum":{{"dataPoints":[{}],"aggregationTemporality":2,"isMonotonic":false}}}}"#,
        dp("2.5")
    );
    let batch = ok(&packet(&[sum]));
    assert_eq!(value(&batch, "pm2_5_mass"), Some(2.5));

    let unknown_sum = format!(
        r#"{{"name":"co2_ppm","sum":{{"dataPoints":[{}]}}}}"#,
        dp("612")
    );
    let batch = ok(&packet(&[unknown_sum]));
    assert_eq!(batch.extra, vec![("co2_ppm".to_owned(), 612.0)]);
}

#[test]
fn gauge_comes_before_sum_in_one_metric() {
    let both = format!(
        r#"{{"name":"pm2_5_mass","sum":{{"dataPoints":[{}]}},"gauge":{{"dataPoints":[{}]}}}}"#,
        dp("9"),
        dp("1")
    );
    let batch = ok(&packet(&[both]));
    assert_eq!(value(&batch, "pm2_5_mass"), Some(1.0));
}

#[test]
fn histogram_only_metrics_are_ignored() {
    let histogram = |name: &str| {
        format!(
            r#"{{"name":"{name}","histogram":{{"dataPoints":[{{"count":"3","sum":6.5,"bucketCounts":["1","2"],"explicitBounds":[1.0],"timeUnixNano":"{NOW_NANOS}"}}],"aggregationTemporality":1}}}}"#
        )
    };
    let exp_histogram = r#"{"name":"pm10_mass","exponentialHistogram":{"dataPoints":[{"count":"1","sum":2.0,"scale":0}]}}"#;
    let summary = r#"{"name":"heap_free","summary":{"dataPoints":[{"count":"1","sum":2.0}]}}"#;

    // Next to a real metric: no value, and no `extra` entry for the unknown name.
    let body = packet(&[
        histogram("temperature_celsius"),
        histogram("hist_unknown"),
        exp_histogram.to_owned(),
        summary.to_owned(),
        simple("pm2_5_mass", "2.5"),
    ]);
    let batch = ok(&body);
    assert_eq!(present(&batch), 1);
    assert_eq!(value(&batch, "pm2_5_mass"), Some(2.5));
    assert!(batch.extra.is_empty());

    // Alone: nothing to store.
    let only = packet(&[histogram("temperature_celsius"), histogram("hist_unknown")]);
    assert_eq!(try_parse(&only), Err(ParseError::NoValues));
}

#[test]
fn unknown_fields_at_every_level_are_ignored() {
    let body = format!(
        r#"{{
  "topLevelUnknown": {{"a": [1, 2, {{"b": null}}], "c": "text"}},
  "resourceMetrics": [{{
    "schemaUrl": "https://example.invalid/schema",
    "unknownRm": [true, false, null],
    "resource": {{
      "droppedAttributesCount": 0,
      "unknownResource": {{"x": {{"y": [1, {{"z": null}}]}}}},
      "attributes": [{{
        "key": "service.version",
        "unknownKv": [1, 2, 3],
        "value": {{"stringValue": "1.0.0", "intValue": "5", "unknownValue": {{}}}}
      }}]
    }},
    "scopeMetrics": [{{
      "schemaUrl": "s",
      "scope": {{"name": "home-sensors", "version": "1.0.0", "attributes": []}},
      "unknownScope": 1.5,
      "metrics": [{{
        "description": "d",
        "unit": "ug/m3",
        "metadata": [{{"key": "k"}}],
        "unknownMetric": "x",
        "name": "pm2_5_mass",
        "gauge": {{
          "unknownGauge": [[], {{}}],
          "dataPoints": [{{
            "unknownPoint": {{"deep": [1, 2, 3]}},
            "startTimeUnixNano": "1",
            "exemplars": [{{"asDouble": 99, "timeUnixNano": "5"}}],
            "attributes": [{{
              "key": "location",
              "unknownKv": 1,
              "value": {{"stringValue": "test_room", "unknownValue": 2}}
            }}],
            "asDouble": 2.5,
            "timeUnixNano": "{NOW_NANOS}",
            "flags": 0
          }}]
        }}
      }}]
    }}]
  }}]
}}"#
    );
    let batch = ok(&body);
    assert_eq!(value(&batch, "pm2_5_mass"), Some(2.5));
    assert_eq!(present(&batch), 1);
    assert!(batch.extra.is_empty());
    assert_eq!(batch.location.as_deref(), Some("test_room"));
    assert_eq!(batch.firmware.as_deref(), Some("1.0.0"));
    assert_eq!(batch.ts, NOW);
}

#[test]
fn null_in_optional_places_is_tolerated() {
    let good_scope = scope(&[good_metric()]);
    let good_rm = rm(&resource("1.0.0"), std::slice::from_ref(&good_scope));
    let point = dp("1");

    // Each case: (label, a body whose only usable value is pm2_5_mass = 2.5).
    let cases: Vec<(&str, String)> = vec![
        (
            "resource",
            wrap(&[rm("null", std::slice::from_ref(&good_scope))]),
        ),
        (
            "resource.attributes",
            wrap(&[rm(r#"{"attributes":null}"#, std::slice::from_ref(&good_scope))]),
        ),
        (
            "kv.value",
            wrap(&[rm(
                r#"{"attributes":[{"key":"service.version","value":null}]}"#,
                std::slice::from_ref(&good_scope),
            )]),
        ),
        (
            "kv.key",
            wrap(&[rm(
                r#"{"attributes":[{"key":null,"value":{"stringValue":"x"}}]}"#,
                std::slice::from_ref(&good_scope),
            )]),
        ),
        (
            "scopeMetrics",
            wrap(&[r#"{"resource":null,"scopeMetrics":null}"#.to_owned(), good_rm.clone()]),
        ),
        (
            "metrics",
            wrap(&[rm(
                &resource("1.0.0"),
                &[r#"{"metrics":null}"#.to_owned(), good_scope.clone()],
            )]),
        ),
        (
            "gauge",
            packet(&[
                r#"{"name":"temperature_celsius","gauge":null}"#.to_owned(),
                good_metric(),
            ]),
        ),
        (
            "sum",
            packet(&[
                r#"{"name":"temperature_celsius","sum":null}"#.to_owned(),
                good_metric(),
            ]),
        ),
        (
            "dataPoints",
            packet(&[
                r#"{"name":"temperature_celsius","gauge":{"dataPoints":null}}"#.to_owned(),
                good_metric(),
            ]),
        ),
        (
            "datapoint.attributes",
            packet(&[
                r#"{"name":"pm2_5_mass","gauge":{"dataPoints":[{"attributes":null,"asDouble":2.5}]}}"#.to_owned(),
            ]),
        ),
        (
            "name",
            packet(&[
                format!(r#"{{"name":null,"gauge":{{"dataPoints":[{point}]}}}}"#),
                good_metric(),
            ]),
        ),
        (
            "name missing",
            packet(&[
                format!(r#"{{"gauge":{{"dataPoints":[{point}]}}}}"#),
                good_metric(),
            ]),
        ),
    ];
    for (label, body) in &cases {
        let batch = ok(body);
        assert_eq!(value(&batch, "pm2_5_mass"), Some(2.5), "{label}");
        assert!(batch.extra.is_empty(), "{label}: {:?}", batch.extra);
        // The null part must not add a value of its own.
        assert_eq!(value(&batch, "temperature_celsius"), None, "{label}");
        assert_eq!(present(&batch), 1, "{label}");
    }
}

#[test]
fn null_in_optional_places_alone_gives_no_values() {
    let bodies = [
        r#"{"resourceMetrics":null}"#,
        r#"{"resourceMetrics":[{"resource":null,"scopeMetrics":null}]}"#,
        r#"{"resourceMetrics":[{"scopeMetrics":[{"metrics":null}]}]}"#,
        r#"{"resourceMetrics":[{"scopeMetrics":[{"metrics":[{"name":"pm2_5_mass","gauge":null}]}]}]}"#,
        r#"{"resourceMetrics":[{"scopeMetrics":[{"metrics":[{"name":"pm2_5_mass","gauge":{"dataPoints":null}}]}]}]}"#,
        r#"{"resourceMetrics":[{"scopeMetrics":[{"metrics":[{"name":null,"gauge":{"dataPoints":[{"asDouble":1}]}}]}]}]}"#,
    ];
    for body in bodies {
        assert_eq!(try_parse(body), Err(ParseError::NoValues), "{body}");
    }
}

#[test]
fn escaped_metric_name_still_matches_a_known_metric() {
    for name in [r"pm2_5_\u006dass", r"\u0070m2_5_mass", r"pm2_5_mas\u0073"] {
        let batch = ok(&packet(&[simple(name, "2.5")]));
        assert_eq!(value(&batch, "pm2_5_mass"), Some(2.5), "{name}");
        assert!(batch.extra.is_empty(), "{name}");
    }
    let batch = ok(&packet(&[simple(r"temperature_\u0063elsius", "20")]));
    assert_eq!(value(&batch, "temperature_celsius"), Some(20.0));
}

#[test]
fn escaped_unknown_metric_name_is_decoded_in_extra() {
    let batch = ok(&packet(&[
        simple(r"caf\u00e9_ppm", "1"),
        simple("na\\\"me", "2"),
        simple(r"sm\ud83d\ude00ke", "3"),
    ]));
    assert_eq!(
        batch.extra,
        vec![
            ("café_ppm".to_owned(), 1.0),
            ("na\"me".to_owned(), 2.0),
            ("sm😀ke".to_owned(), 3.0),
        ]
    );
}

#[test]
fn escaped_and_raw_non_ascii_strings_are_decoded() {
    let body = |location: &str| {
        packet(&[metric(
            "pm2_5_mass",
            &[dp_attrs(&[("location", location)], "2.5")],
        )])
    };
    let cases = [
        (r"K\u00fcche", "Küche"),
        ("Küche", "Küche"),
        (r"\u00dcber", "Über"),
        (r#"a\"b"#, "a\"b"),
        (r"tab\there", "tab\there"),
        (r"\ud83d\ude00", "😀"),
        ("日本語", "日本語"),
    ];
    for (raw, want) in cases {
        let batch = ok(&body(raw));
        assert_eq!(batch.location.as_deref(), Some(want), "{raw}");
    }

    // The same for device_id and service.version.
    let body = wrap(&[rm(
        &resource(r"v\u00e9r"),
        &[scope(&[metric(
            "pm2_5_mass",
            &[dp_attrs(&[("device_id", r"d\u00e9vice")], "2.5")],
        )])],
    )]);
    let batch = ok(&body);
    assert_eq!(batch.device_key, "dévice");
    assert_eq!(batch.firmware.as_deref(), Some("vér"));
}

#[test]
fn escaped_key_still_matches_the_attribute() {
    let point = r#"{"attributes":[{"key":"\u006cocation","value":{"stringValue":"room"}},{"key":"device_\u0069d","value":{"stringValue":"dev"}}],"asDouble":2.5}"#;
    let batch = ok(&packet(&[metric("pm2_5_mass", &[point.to_owned()])]));
    assert_eq!(batch.location.as_deref(), Some("room"));
    assert_eq!(batch.device_key, "dev");
}

// ---------------------------------------------------------------------------
// Item 8: duplicates.
// ---------------------------------------------------------------------------

#[test]
fn known_name_twice_keeps_the_first() {
    let batch = ok(&packet(&[
        simple("pm2_5_mass", "1"),
        simple("humidity_percent", "50"),
        simple("pm2_5_mass", "2"),
    ]));
    assert_eq!(value(&batch, "pm2_5_mass"), Some(1.0));
    assert_eq!(value(&batch, "humidity_percent"), Some(50.0));
    assert!(batch.extra.is_empty());
}

#[test]
fn known_name_twice_across_resources_keeps_the_first() {
    let body = wrap(&[
        rm(&resource("1.0.0"), &[scope(&[simple("pm2_5_mass", "1")])]),
        rm(&resource("2.0.0"), &[scope(&[simple("pm2_5_mass", "2")])]),
    ]);
    assert_eq!(value(&ok(&body), "pm2_5_mass"), Some(1.0));
}

#[test]
fn unknown_name_twice_gives_one_entry_with_the_first_value() {
    let batch = ok(&packet(&[
        simple("co2_ppm", "600"),
        simple("voc_index", "80"),
        simple("co2_ppm", "700"),
    ]));
    assert_eq!(
        batch.extra,
        vec![
            ("co2_ppm".to_owned(), 600.0),
            ("voc_index".to_owned(), 80.0)
        ]
    );
}

#[test]
fn two_datapoints_in_one_metric_keep_the_first() {
    let known = ok(&packet(&[metric("pm2_5_mass", &[dp("1"), dp("2")])]));
    assert_eq!(value(&known, "pm2_5_mass"), Some(1.0));

    let unknown = ok(&packet(&[metric("co2_ppm", &[dp("600"), dp("700")])]));
    assert_eq!(unknown.extra, vec![("co2_ppm".to_owned(), 600.0)]);
}

#[test]
fn a_first_datapoint_without_value_does_not_block_the_second() {
    let batch = ok(&packet(&[
        metric("pm2_5_mass", &[dp("null"), dp("2")]),
        simple("co2_ppm", "null"),
        simple("co2_ppm", "700"),
    ]));
    assert_eq!(value(&batch, "pm2_5_mass"), Some(2.0));
    assert_eq!(batch.extra, vec![("co2_ppm".to_owned(), 700.0)]);
}
