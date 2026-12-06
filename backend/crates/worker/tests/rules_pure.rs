//! Native tests for the pure helpers of `rules`: `check_id`, `parse_rule`,
//! `needs_state_reset`, `rule_json`, `test_message` and `test_response`.

use std::collections::BTreeSet;

use aqm_model::{
    Op, Priority, Rule, RuleInput, RuleJson, RuleKind, SendOutcome, TestResponse, METRICS,
};
use aqm_worker::error::ApiError;
use aqm_worker::rules::{
    check_id, needs_state_reset, parse_rule, rule_json, test_message, test_response,
    MAX_RULE_BODY_BYTES, MAX_RULE_ID,
};
use serde_json::{json, Value};

const NOW: i64 = 1_700_000_000;

// ---------------------------------------------------------------------------
// constants and check_id
// ---------------------------------------------------------------------------

#[test]
fn limits_are_the_documented_ones() {
    assert_eq!(MAX_RULE_BODY_BYTES, 4096);
    assert_eq!(MAX_RULE_ID, 9_007_199_254_740_991);
    assert_eq!(MAX_RULE_ID, (1_i64 << 53) - 1);
}

#[test]
fn check_id_accepts_the_range_up_to_2_pow_53_minus_1() {
    assert!(check_id(1).is_ok());
    assert!(check_id(42).is_ok());
    assert!(check_id((1_i64 << 53) - 1).is_ok());
    assert!(check_id(MAX_RULE_ID).is_ok());
}

#[test]
fn check_id_refuses_ids_above_2_pow_53_minus_1() {
    for id in [1_i64 << 53, (1_i64 << 53) + 1, i64::MAX] {
        let err = check_id(id).expect_err("id is too large");
        assert_eq!(err.status, 400, "{id}");
        assert_eq!(err.code, "bad_request", "{id}");
        assert!(!err.message.is_empty());
    }
}

// ---------------------------------------------------------------------------
// parse_rule: shape errors
// ---------------------------------------------------------------------------

/// A body that parses and validates.
const OFFLINE: &str = r#"{"kind": "offline", "hold_s": 300, "title": "Датчик молчит"}"#;

/// The error of a body that must be refused as `bad_request`; returns its message.
fn bad_request(body: &str, path_id: i64) -> String {
    let err =
        parse_rule(body.as_bytes(), path_id).expect_err(&format!("body must be refused: {body}"));
    assert_eq!(err.status, 400, "{body}");
    assert_eq!(err.code, "bad_request", "{body}");
    err.message
}

fn threshold(extra: Value) -> String {
    let mut body = json!({
        "kind": "threshold",
        "metric": "pm2_5_mass",
        "op": "gt",
        "fire_at": 35,
        "hold_s": 300,
        "title": "PM2.5 высокий",
    });
    for (name, value) in extra.as_object().expect("extra is an object") {
        body[name] = value.clone();
    }
    body.to_string()
}

#[test]
fn parse_rule_invalid_json_or_empty_body() {
    for body in [
        "",
        "   ",
        "{",
        "not json",
        r#"{"kind": "offline""#,
        "{'kind': 1}",
    ] {
        let message = bad_request(body, 7);
        assert!(
            message.starts_with("body is not valid JSON"),
            "{body:?}: {message}"
        );
    }
    // Not UTF-8.
    let err = parse_rule(&[0xff, 0xfe, 0x00], 7).expect_err("not UTF-8");
    assert_eq!((err.status, err.code), (400, "bad_request"));
    assert!(err.message.starts_with("body is not valid JSON"));
}

#[test]
fn parse_rule_array_or_scalar_is_not_an_object() {
    for body in [
        "[]",
        "[1, 2]",
        &format!("[{OFFLINE}]"),
        "5",
        "1.5",
        r#""x""#,
        "true",
        "null",
    ] {
        let message = bad_request(body, 7);
        assert!(
            message.starts_with("body must be a JSON object"),
            "{body:?}: {message}"
        );
    }
}

#[test]
fn parse_rule_unknown_field_is_named() {
    let body = r#"{"kind": "offline", "hold_s": 300, "title": "t", "colour": "red"}"#;
    assert!(bad_request(body, 7).contains("colour"));

    // A misspelt optional field must not silently become null.
    let body = threshold(json!({ "fire_att": 40 }));
    assert!(bad_request(&body, 7).contains("fire_att"));

    // Field names are case sensitive.
    let body = r#"{"Kind": "offline", "hold_s": 300, "title": "t"}"#;
    assert!(bad_request(body, 7).contains("Kind"));
}

#[test]
fn parse_rule_id_must_equal_the_path() {
    assert!(parse_rule(threshold(json!({ "id": 8 })).as_bytes(), 7).is_err());
    let message = bad_request(&threshold(json!({ "id": 8 })), 7);
    assert!(message.contains('7') && message.contains('8'), "{message}");
    bad_request(&threshold(json!({ "id": 0 })), 7);
    bad_request(&threshold(json!({ "id": -7 })), 7);
}

#[test]
fn parse_rule_id_of_another_type_is_bad_request() {
    // A string, a float (even a whole one), null, bool, array, object.
    for id in [
        json!("7"),
        json!(7.5),
        json!(7.0),
        json!(null),
        json!(true),
        json!([7]),
        json!({ "id": 7 }),
    ] {
        bad_request(&threshold(json!({ "id": id })), 7);
    }
}

#[test]
fn parse_rule_missing_required_fields() {
    let body = r#"{"hold_s": 300, "title": "t"}"#;
    assert!(bad_request(body, 7).contains("kind"));

    let body = r#"{"kind": "offline", "title": "t"}"#;
    assert!(bad_request(body, 7).contains("hold_s"));

    let body = r#"{"kind": "offline", "hold_s": 300}"#;
    assert!(bad_request(body, 7).contains("title"));

    // Only optional fields.
    bad_request("{}", 7);
    bad_request(r#"{"id": 7}"#, 7);
}

#[test]
fn parse_rule_wrong_types() {
    let wrong = [
        json!({ "hold_s": "300" }),
        json!({ "hold_s": 300.5 }),
        json!({ "hold_s": null }),
        json!({ "title": 5 }),
        json!({ "title": null }),
        json!({ "title": ["t"] }),
        json!({ "enabled": "true" }),
        json!({ "enabled": 1 }),
        json!({ "enabled": null }),
        json!({ "fire_at": "35" }),
        json!({ "fire_at": true }),
        json!({ "clear_at": "30" }),
        json!({ "metric": 5 }),
        json!({ "metric": ["pm2_5_mass"] }),
        json!({ "device": 5 }),
        json!({ "device": ["aqm-01"] }),
        json!({ "kind": 1 }),
        json!({ "kind": null }),
        json!({ "op": true }),
        json!({ "priority": 1 }),
        json!({ "priority": null }),
    ];
    for extra in wrong {
        bad_request(&threshold(extra.clone()), 7);
    }
}

#[test]
fn parse_rule_unknown_enum_values() {
    let wrong = [
        json!({ "kind": "weird" }),
        json!({ "kind": "Threshold" }),
        json!({ "kind": "" }),
        json!({ "op": "ge" }),
        json!({ "op": "GT" }),
        json!({ "op": ">" }),
        json!({ "priority": "loud" }),
        json!({ "priority": "High" }),
        json!({ "priority": "" }),
    ];
    for extra in wrong {
        bad_request(&threshold(extra.clone()), 7);
    }
}

// ---------------------------------------------------------------------------
// parse_rule: accepted bodies
// ---------------------------------------------------------------------------

#[test]
fn parse_rule_accepts_a_threshold_body() {
    let input = parse_rule(threshold(json!({})).as_bytes(), 7).expect("valid rule");
    assert_eq!(
        input,
        RuleInput {
            device: None,
            kind: RuleKind::Threshold,
            metric: Some("pm2_5_mass".to_owned()),
            op: Some(Op::Gt),
            fire_at: Some(35.0),
            clear_at: None,
            hold_s: 300,
            title: "PM2.5 высокий".to_owned(),
            priority: Priority::Normal,
            enabled: true,
        }
    );
}

#[test]
fn parse_rule_defaults() {
    let input = parse_rule(OFFLINE.as_bytes(), 7).expect("valid rule");
    assert_eq!(input.priority, Priority::Normal);
    assert!(input.enabled);
    assert_eq!(input.device, None);
    assert_eq!(input.metric, None);
    assert_eq!(input.op, None);
    assert_eq!(input.fire_at, None);
    assert_eq!(input.clear_at, None);
    assert_eq!(input.kind, RuleKind::Offline);
    assert_eq!(input.hold_s, 300);
    assert_eq!(input.title, "Датчик молчит");

    // Explicit nulls read as absent.
    let body = r#"{"kind": "offline", "hold_s": 300, "title": "t", "device": null,
                   "metric": null, "op": null, "fire_at": null, "clear_at": null}"#;
    assert_eq!(parse_rule(body.as_bytes(), 7).unwrap().device, None);
}

#[test]
fn parse_rule_accepts_every_field_at_once() {
    let body = json!({
        "id": 7,
        "device": "aqm-01",
        "kind": "threshold",
        "metric": "temperature_celsius",
        "op": "lt",
        "fire_at": 10.5,
        "clear_at": 12,
        "hold_s": 0,
        "title": "Холодно",
        "priority": "high",
        "enabled": false,
        "updated_at": 123,
    })
    .to_string();
    let input = parse_rule(body.as_bytes(), 7).expect("valid rule");
    assert_eq!(
        input,
        RuleInput {
            device: Some("aqm-01".to_owned()),
            kind: RuleKind::Threshold,
            metric: Some("temperature_celsius".to_owned()),
            op: Some(Op::Lt),
            fire_at: Some(10.5),
            clear_at: Some(12.0),
            hold_s: 0,
            title: "Холодно".to_owned(),
            priority: Priority::High,
            enabled: false,
        }
    );
}

#[test]
fn parse_rule_accepts_every_kind_and_priority() {
    for priority in ["quiet", "normal", "high"] {
        let body = threshold(json!({ "priority": priority }));
        let input = parse_rule(body.as_bytes(), 7).unwrap();
        assert_eq!(input.priority.as_str(), priority);
    }
    let missing = r#"{"kind": "missing", "metric": "wifi_rssi", "hold_s": 600, "title": "t"}"#;
    assert_eq!(
        parse_rule(missing.as_bytes(), 7).unwrap().kind,
        RuleKind::Missing
    );
}

#[test]
fn parse_rule_accepts_an_id_equal_to_the_path() {
    let with_id = threshold(json!({ "id": 7 }));
    assert_eq!(
        parse_rule(with_id.as_bytes(), 7).unwrap(),
        parse_rule(threshold(json!({})).as_bytes(), 7).unwrap()
    );
    // Largest id.
    let body = threshold(json!({ "id": MAX_RULE_ID }));
    assert!(parse_rule(body.as_bytes(), MAX_RULE_ID).is_ok());
}

#[test]
fn parse_rule_ignores_updated_at() {
    let plain = parse_rule(threshold(json!({})).as_bytes(), 7).unwrap();
    for updated_at in [json!(0), json!(123), json!(NOW), json!(-5)] {
        let body = threshold(json!({ "updated_at": updated_at }));
        assert_eq!(parse_rule(body.as_bytes(), 7).unwrap(), plain);
    }
}

#[test]
fn parse_rule_accepts_a_rule_as_get_returns_it() {
    // `GET` output sent back as it is: `id` and `updated_at` included.
    let rule = RuleJson {
        id: 7,
        body: parse_rule(threshold(json!({ "device": "aqm-01" })).as_bytes(), 7).unwrap(),
        updated_at: NOW,
    };
    let body = serde_json::to_vec(&rule).unwrap();
    assert_eq!(parse_rule(&body, 7).unwrap(), rule.body);
}

// ---------------------------------------------------------------------------
// parse_rule: validation failures
// ---------------------------------------------------------------------------

/// `invalid_rule` for a well-shaped body; the message is the validator's own.
fn invalid_rule(body: &str, field_prefix: &str) {
    let input: RuleInput = serde_json::from_str(body).expect("body has the rule shape");
    let expected = aqm_alerts::validate(&input).expect_err("body breaks a rule constraint");
    assert!(
        expected.starts_with(field_prefix),
        "validator message {expected:?} does not start with {field_prefix:?}"
    );

    let err: ApiError = parse_rule(body.as_bytes(), 7).expect_err(body);
    assert_eq!(err.status, 400, "{body}");
    assert_eq!(err.code, "invalid_rule", "{body}");
    assert_eq!(err.message, expected, "{body}");
}

#[test]
fn parse_rule_threshold_without_metric() {
    let body = r#"{"kind": "threshold", "op": "gt", "fire_at": 35, "hold_s": 300, "title": "t"}"#;
    invalid_rule(body, "metric:");
}

#[test]
fn parse_rule_unknown_metric() {
    let body = threshold(json!({ "metric": "co2_ppm" }));
    invalid_rule(&body, "metric:");
}

#[test]
fn parse_rule_clear_at_on_the_wrong_side() {
    // gt: the clearing level must not be above the firing level.
    let body = threshold(json!({ "op": "gt", "fire_at": 35, "clear_at": 40 }));
    invalid_rule(&body, "clear_at:");
    // lt: it must not be below it.
    let body = threshold(json!({ "op": "lt", "fire_at": 10, "clear_at": 5 }));
    invalid_rule(&body, "clear_at:");
}

#[test]
fn parse_rule_offline_with_a_metric() {
    let body = r#"{"kind": "offline", "metric": "pm2_5_mass", "hold_s": 300, "title": "t"}"#;
    invalid_rule(body, "metric:");
}

#[test]
fn parse_rule_hold_s_too_small_for_offline() {
    let body = r#"{"kind": "offline", "hold_s": 149, "title": "t"}"#;
    invalid_rule(body, "hold_s:");
    let body = r#"{"kind": "offline", "hold_s": 0, "title": "t"}"#;
    invalid_rule(body, "hold_s:");
}

#[test]
fn parse_rule_missing_hold_s_is_capped_at_one_hour() {
    let body = r#"{"kind": "missing", "metric": "pm2_5_mass", "hold_s": 3601, "title": "t"}"#;
    invalid_rule(body, "hold_s:");
    let body = r#"{"kind": "missing", "metric": "pm2_5_mass", "hold_s": 604800, "title": "t"}"#;
    invalid_rule(body, "hold_s:");

    let body = r#"{"kind": "missing", "metric": "pm2_5_mass", "hold_s": 3600, "title": "t"}"#;
    assert_eq!(parse_rule(body.as_bytes(), 7).unwrap().hold_s, 3600);
    // Offline keeps the week.
    let body = r#"{"kind": "offline", "hold_s": 604800, "title": "t"}"#;
    assert_eq!(parse_rule(body.as_bytes(), 7).unwrap().hold_s, 604_800);
}

#[test]
fn parse_rule_blank_title() {
    for title in ["", "   ", "\u{a0}"] {
        let body = threshold(json!({ "title": title }));
        invalid_rule(&body, "title:");
    }
}

#[test]
fn parse_rule_boundary_values_that_validate() {
    // hold_s = 150 is the smallest for offline; 0 is fine for threshold.
    let body = r#"{"kind": "offline", "hold_s": 150, "title": "t"}"#;
    assert!(parse_rule(body.as_bytes(), 7).is_ok());
    assert!(parse_rule(threshold(json!({ "hold_s": 0 })).as_bytes(), 7).is_ok());
    // clear_at equal to fire_at is allowed.
    let body = threshold(json!({ "fire_at": 35, "clear_at": 35 }));
    assert!(parse_rule(body.as_bytes(), 7).is_ok());
    // Every metric name is accepted.
    for metric in METRICS {
        let body = threshold(json!({ "metric": metric }));
        assert!(parse_rule(body.as_bytes(), 7).is_ok(), "{metric}");
    }
}

// ---------------------------------------------------------------------------
// needs_state_reset
// ---------------------------------------------------------------------------

const DEVICE_A: Option<i64> = Some(3);

fn stored() -> Rule {
    Rule {
        id: 7,
        device_id: DEVICE_A,
        kind: RuleKind::Threshold,
        metric: Some("pm2_5_mass".to_owned()),
        op: Some(Op::Gt),
        fire_at: Some(35.0),
        clear_at: Some(30.0),
        hold_s: 300,
        title: "PM2.5 высокий".to_owned(),
        priority: Priority::Normal,
        enabled: true,
        updated_at: 1000,
    }
}

/// The body that describes `rule` exactly (its device key is irrelevant to
/// `needs_state_reset`, which compares the resolved id).
fn same_input(rule: &Rule) -> RuleInput {
    RuleInput {
        device: rule.device_id.map(|_| "aqm-01".to_owned()),
        kind: rule.kind,
        metric: rule.metric.clone(),
        op: rule.op,
        fire_at: rule.fire_at,
        clear_at: rule.clear_at,
        hold_s: rule.hold_s,
        title: rule.title.clone(),
        priority: rule.priority,
        enabled: rule.enabled,
    }
}

#[test]
fn needs_state_reset_nothing_changed() {
    let old = stored();
    assert!(!needs_state_reset(&old, &same_input(&old), DEVICE_A));

    // Rules for every device.
    let old = Rule {
        device_id: None,
        ..stored()
    };
    assert!(!needs_state_reset(&old, &same_input(&old), None));
}

#[test]
fn needs_state_reset_when_disabled() {
    let old = stored();
    let new = RuleInput {
        enabled: false,
        ..same_input(&old)
    };
    assert!(needs_state_reset(&old, &new, DEVICE_A));

    // Already disabled: disabling again still deletes the rows.
    let old = Rule {
        enabled: false,
        ..stored()
    };
    let new = RuleInput {
        enabled: false,
        ..same_input(&old)
    };
    assert!(needs_state_reset(&old, &new, DEVICE_A));

    // Enabling a rule whose state was already cleared keeps what is there.
    let new = RuleInput {
        enabled: true,
        ..same_input(&old)
    };
    assert!(!needs_state_reset(&old, &new, DEVICE_A));
}

#[test]
fn needs_state_reset_when_the_kind_changes() {
    let old = stored();
    for kind in [RuleKind::Missing, RuleKind::Offline] {
        let new = RuleInput {
            kind,
            ..same_input(&old)
        };
        assert!(needs_state_reset(&old, &new, DEVICE_A), "{kind:?}");
    }
    // Back the other way, with the metric unchanged.
    let old = Rule {
        kind: RuleKind::Missing,
        op: None,
        fire_at: None,
        clear_at: None,
        ..stored()
    };
    let new = RuleInput {
        kind: RuleKind::Threshold,
        ..same_input(&old)
    };
    assert!(needs_state_reset(&old, &new, DEVICE_A));
}

#[test]
fn needs_state_reset_when_the_metric_changes() {
    // A -> B
    let old = stored();
    let new = RuleInput {
        metric: Some("pm10_mass".to_owned()),
        ..same_input(&old)
    };
    assert!(needs_state_reset(&old, &new, DEVICE_A));

    // Some -> None
    let new = RuleInput {
        metric: None,
        ..same_input(&old)
    };
    assert!(needs_state_reset(&old, &new, DEVICE_A));

    // None -> Some, kind unchanged.
    let old = Rule {
        kind: RuleKind::Offline,
        metric: None,
        op: None,
        fire_at: None,
        clear_at: None,
        ..stored()
    };
    let new = RuleInput {
        metric: Some("pm2_5_mass".to_owned()),
        ..same_input(&old)
    };
    assert!(needs_state_reset(&old, &new, DEVICE_A));
}

#[test]
fn needs_state_reset_when_the_device_changes() {
    // None -> Some
    let old = Rule {
        device_id: None,
        ..stored()
    };
    assert!(needs_state_reset(&old, &same_input(&old), Some(3)));

    // Some -> None
    let old = stored();
    let new = RuleInput {
        device: None,
        ..same_input(&old)
    };
    assert!(needs_state_reset(&old, &new, None));

    // A -> B
    assert!(needs_state_reset(&old, &same_input(&old), Some(4)));
}

#[test]
fn needs_state_reset_when_op_changes() {
    let old = stored();
    let new = RuleInput {
        op: Some(Op::Lt),
        fire_at: Some(15.0),
        clear_at: Some(18.0),
        ..same_input(&old)
    };
    assert!(needs_state_reset(&old, &new, DEVICE_A));
}

#[test]
fn needs_state_reset_false_for_edits_that_keep_the_state() {
    let old = stored();
    let edits = [
        RuleInput {
            fire_at: Some(50.0),
            ..same_input(&old)
        },
        RuleInput {
            clear_at: Some(20.0),
            ..same_input(&old)
        },
        RuleInput {
            clear_at: None,
            ..same_input(&old)
        },
        RuleInput {
            hold_s: 900,
            ..same_input(&old)
        },
        RuleInput {
            title: "Другой заголовок".to_owned(),
            ..same_input(&old)
        },
        RuleInput {
            priority: Priority::High,
            ..same_input(&old)
        },
        // All of them at once.
        RuleInput {
            fire_at: Some(50.0),
            clear_at: Some(20.0),
            hold_s: 900,
            title: "Другой заголовок".to_owned(),
            priority: Priority::Quiet,
            ..same_input(&old)
        },
    ];
    for (i, new) in edits.iter().enumerate() {
        assert!(!needs_state_reset(&old, new, DEVICE_A), "edit {i}");
    }
}

// ---------------------------------------------------------------------------
// rule_json
// ---------------------------------------------------------------------------

const JSON_FIELDS: [&str; 12] = [
    "id",
    "device",
    "kind",
    "metric",
    "op",
    "fire_at",
    "clear_at",
    "hold_s",
    "title",
    "priority",
    "enabled",
    "updated_at",
];

#[test]
fn rule_json_maps_every_field() {
    let rule = Rule {
        id: 11,
        device_id: Some(3),
        kind: RuleKind::Threshold,
        metric: Some("temperature_celsius".to_owned()),
        op: Some(Op::Lt),
        fire_at: Some(10.5),
        clear_at: Some(12.0),
        hold_s: 600,
        title: "Холодно".to_owned(),
        priority: Priority::High,
        enabled: false,
        updated_at: NOW,
    };
    let json = rule_json(rule, Some("aqm-01".to_owned())).expect("device key is known");
    assert_eq!(json.id, 11);
    assert_eq!(json.updated_at, NOW);
    assert_eq!(
        json.body,
        RuleInput {
            device: Some("aqm-01".to_owned()),
            kind: RuleKind::Threshold,
            metric: Some("temperature_celsius".to_owned()),
            op: Some(Op::Lt),
            fire_at: Some(10.5),
            clear_at: Some(12.0),
            hold_s: 600,
            title: "Холодно".to_owned(),
            priority: Priority::High,
            enabled: false,
        }
    );
}

#[test]
fn rule_json_device_is_the_key_when_device_id_is_set() {
    let json = rule_json(stored(), Some("aqm-01".to_owned())).unwrap();
    assert_eq!(json.body.device.as_deref(), Some("aqm-01"));
}

#[test]
fn rule_json_without_device_id_has_no_device_even_if_a_key_is_passed() {
    let rule = Rule {
        device_id: None,
        ..stored()
    };
    let json = rule_json(rule.clone(), Some("aqm-01".to_owned())).unwrap();
    assert_eq!(json.body.device, None);
    let json = rule_json(rule, None).unwrap();
    assert_eq!(json.body.device, None);
}

#[test]
fn rule_json_device_id_without_a_key_is_an_error() {
    let message = rule_json(stored(), None).expect_err("the device row is missing");
    assert!(!message.is_empty());
}

#[test]
fn rule_json_serializes_flat_with_exactly_the_documented_fields() {
    let json = rule_json(stored(), Some("aqm-01".to_owned())).unwrap();
    let value = serde_json::to_value(&json).unwrap();
    let object = value.as_object().expect("a JSON object");
    let names: BTreeSet<&str> = object.keys().map(String::as_str).collect();
    assert_eq!(names, BTreeSet::from(JSON_FIELDS));
    assert!(!object.contains_key("body"));

    assert_eq!(
        value,
        json!({
            "id": 7,
            "device": "aqm-01",
            "kind": "threshold",
            "metric": "pm2_5_mass",
            "op": "gt",
            "fire_at": 35.0,
            "clear_at": 30.0,
            "hold_s": 300,
            "title": "PM2.5 высокий",
            "priority": "normal",
            "enabled": true,
            "updated_at": 1000,
        })
    );

    // The same fields, null where the rule has nothing.
    let offline = Rule {
        device_id: None,
        kind: RuleKind::Offline,
        metric: None,
        op: None,
        fire_at: None,
        clear_at: None,
        ..stored()
    };
    let value = serde_json::to_value(rule_json(offline, None).unwrap()).unwrap();
    let object = value.as_object().unwrap();
    let names: BTreeSet<&str> = object.keys().map(String::as_str).collect();
    assert_eq!(names, BTreeSet::from(JSON_FIELDS));
    for name in ["device", "metric", "op", "fire_at", "clear_at"] {
        assert_eq!(object[name], Value::Null, "{name}");
    }
    assert_eq!(object["kind"], "offline");
}

// ---------------------------------------------------------------------------
// test_message
// ---------------------------------------------------------------------------

fn has_cyrillic(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё'))
}

#[test]
fn test_message_has_normal_priority_and_the_given_timestamp() {
    for now in [0, NOW, i64::MAX] {
        let message = test_message(now);
        assert_eq!(message.priority, 0);
        assert_eq!(message.timestamp, now);
    }
}

#[test]
fn test_message_fits_pushover_limits_and_is_russian() {
    let message = test_message(NOW);
    assert!(!message.title.trim().is_empty());
    assert!(message.title.chars().count() <= 250);
    assert!(!message.message.trim().is_empty());
    assert!(message.message.chars().count() <= 1024);
    assert!(has_cyrillic(&message.title), "{}", message.title);
    assert!(has_cyrillic(&message.message), "{}", message.message);
    // Same text whatever the time.
    assert_eq!(test_message(0).title, message.title);
    assert_eq!(test_message(0).message, message.message);
}

// ---------------------------------------------------------------------------
// test_response
// ---------------------------------------------------------------------------

#[test]
fn test_response_accepted() {
    assert_eq!(
        test_response(&SendOutcome::Accepted),
        TestResponse {
            accepted: true,
            status: Some(200),
            error: None,
        }
    );
}

#[test]
fn test_response_refused_keeps_status_and_reason() {
    let outcome = SendOutcome::Refused {
        status: Some(400),
        reason: "user identifier is invalid".to_owned(),
    };
    assert_eq!(
        test_response(&outcome),
        TestResponse {
            accepted: false,
            status: Some(400),
            error: Some("user identifier is invalid".to_owned()),
        }
    );

    // No request was made: no status.
    let reason = "not sent: PUSHOVER_TOKEN, PUSHOVER_USER and PUSHOVER_URL must all be set";
    let outcome = SendOutcome::Refused {
        status: None,
        reason: reason.to_owned(),
    };
    assert_eq!(
        test_response(&outcome),
        TestResponse {
            accepted: false,
            status: None,
            error: Some(reason.to_owned()),
        }
    );
}

#[test]
fn test_response_failed_keeps_status_and_reason() {
    let outcome = SendOutcome::Failed {
        status: Some(503),
        reason: "service unavailable".to_owned(),
    };
    assert_eq!(
        test_response(&outcome),
        TestResponse {
            accepted: false,
            status: Some(503),
            error: Some("service unavailable".to_owned()),
        }
    );

    // No answer at all.
    let outcome = SendOutcome::Failed {
        status: None,
        reason: "network error: timeout".to_owned(),
    };
    assert_eq!(
        test_response(&outcome),
        TestResponse {
            accepted: false,
            status: None,
            error: Some("network error: timeout".to_owned()),
        }
    );
}

#[test]
fn test_response_serializes_as_documented() {
    let value = serde_json::to_value(test_response(&SendOutcome::Accepted)).unwrap();
    assert_eq!(
        value,
        json!({ "accepted": true, "status": 200, "error": null })
    );
    let outcome = SendOutcome::Failed {
        status: None,
        reason: "boom".to_owned(),
    };
    let value = serde_json::to_value(test_response(&outcome)).unwrap();
    assert_eq!(
        value,
        json!({ "accepted": false, "status": null, "error": "boom" })
    );
}
