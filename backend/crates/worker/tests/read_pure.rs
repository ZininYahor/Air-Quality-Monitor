//! Native tests for the pure helpers of `read`: `device_param`, `is_online`,
//! `age_s`, `SampleRow::into_values`, `merge_extra` and `sort_events`.

use std::collections::BTreeMap;

use aqm_model::{EventJson, EventKind, Priority, METRICS, ONLINE_WINDOW_S};
use aqm_worker::error::ApiError;
use aqm_worker::read::{
    age_s, device_param, is_online, merge_extra, query_of_url, sort_events, SampleRow,
};
use serde_json::{json, Value};

// ---------------------------------------------------------------------------
// device_param
// ---------------------------------------------------------------------------

fn param(query: &str) -> Result<Option<String>, ApiError> {
    let raw_url = if query.is_empty() {
        "https://aqm.example/v1/latest".to_owned()
    } else {
        format!("https://aqm.example/v1/latest?{query}")
    };
    device_param(query_of_url(&raw_url))
}

fn assert_bad_request(err: &ApiError) {
    assert_eq!(err.status, 400);
    assert_eq!(err.code, "bad_request");
    assert!(!err.message.is_empty());
}

#[test]
fn device_param_absent_is_none() {
    assert_eq!(param("").unwrap(), None);
    // A query string with other parameters only.
    assert_eq!(param("foo=bar").unwrap(), None);
    // A different name is not `device`.
    assert_eq!(param("devices=aqm-01").unwrap(), None);
    assert_eq!(param("Device=aqm-01").unwrap(), None);
}

#[test]
fn device_param_present_is_some() {
    assert_eq!(param("device=aqm-01").unwrap().as_deref(), Some("aqm-01"));
    assert_eq!(param("device=default").unwrap().as_deref(), Some("default"));
}

#[test]
fn device_param_is_percent_decoded() {
    assert_eq!(param("device=aqm%2D01").unwrap().as_deref(), Some("aqm-01"));
    assert_eq!(param("device=a%20b").unwrap().as_deref(), Some("a b"));
    assert_eq!(param("device=a+b").unwrap().as_deref(), Some("a b"));
    assert_eq!(param("device=a%26b").unwrap().as_deref(), Some("a&b"));
    assert_eq!(
        param("device=%D0%B4%D0%B2%D0%BE%D1%80").unwrap().as_deref(),
        Some("двор")
    );
}

#[test]
fn device_param_empty_is_bad_request() {
    assert_bad_request(&param("device=").unwrap_err());
    // No `=` at all: the name is present with an empty value.
    assert_bad_request(&param("device").unwrap_err());
    assert_bad_request(&param("foo=bar&device=").unwrap_err());
}

#[test]
fn device_param_repeated_first_wins() {
    assert_eq!(param("device=a&device=b").unwrap().as_deref(), Some("a"));
    assert_eq!(
        param("device=aqm-02&x=1&device=aqm-01").unwrap().as_deref(),
        Some("aqm-02")
    );
    // The first one counts even when it is the empty one.
    assert_bad_request(&param("device=&device=b").unwrap_err());
}

#[test]
fn device_param_ignores_other_parameters() {
    assert_eq!(
        param("foo=bar&device=aqm-01&baz=1").unwrap().as_deref(),
        Some("aqm-01")
    );
    assert_eq!(
        param("limit=5&device=aqm-01").unwrap().as_deref(),
        Some("aqm-01")
    );
    assert_eq!(param("limit=5&other=").unwrap(), None);
}

#[test]
fn query_of_url_strips_fragment_and_handles_malformed_percent_escapes() {
    assert_eq!(
        device_param(query_of_url("https://aqm.example/v1/latest?device=s1#frag"))
            .unwrap()
            .as_deref(),
        Some("s1")
    );
    assert_eq!(
        device_param(query_of_url("https://aqm.example/v1/latest#device=s1")).unwrap(),
        None
    );
    // Malformed / truncated percent-escapes pass through literally without panic.
    assert_eq!(param("device=a%ZZb").unwrap().as_deref(), Some("a%ZZb"));
    assert_eq!(param("device=a%2").unwrap().as_deref(), Some("a%2"));
    // Invalid UTF-8 byte sequence becomes lossy replacement character.
    assert_eq!(
        param("device=a%FFb").unwrap().as_deref(),
        Some("a\u{FFFD}b")
    );
}

// ---------------------------------------------------------------------------
// is_online
// ---------------------------------------------------------------------------

const NOW: i64 = 1_700_000_000;

#[test]
fn is_online_within_the_window() {
    assert_eq!(ONLINE_WINDOW_S, 150);
    assert!(is_online(NOW, NOW));
    assert!(is_online(NOW - 1, NOW));
    assert!(is_online(NOW - 150, NOW));
}

#[test]
fn is_online_false_past_the_window() {
    assert!(!is_online(NOW - 151, NOW));
    assert!(!is_online(NOW - 3600, NOW));
    assert!(!is_online(0, NOW));
}

#[test]
fn is_online_true_when_last_seen_is_in_the_future() {
    assert!(is_online(NOW + 1, NOW));
    assert!(is_online(NOW + 600, NOW));
    assert!(is_online(NOW + 1_000_000, NOW));
}

// ---------------------------------------------------------------------------
// age_s
// ---------------------------------------------------------------------------

#[test]
fn age_s_is_the_difference() {
    assert_eq!(age_s(NOW - 60, NOW), 60);
    assert_eq!(age_s(NOW - 1, NOW), 1);
    assert_eq!(age_s(0, 100), 100);
}

#[test]
fn age_s_is_zero_for_now_and_for_the_future() {
    assert_eq!(age_s(NOW, NOW), 0);
    assert_eq!(age_s(NOW + 1, NOW), 0);
    assert_eq!(age_s(NOW + 600, NOW), 0);
}

#[test]
fn age_s_does_not_overflow_on_extreme_values() {
    // now - ts overflows i64: it saturates instead of panicking or wrapping.
    assert_eq!(age_s(i64::MIN, i64::MAX), i64::MAX);
    assert_eq!(age_s(i64::MIN, 0), i64::MAX);
    assert_eq!(age_s(-1, i64::MAX), i64::MAX);
    // The other direction is a future sample: 0.
    assert_eq!(age_s(i64::MAX, i64::MIN), 0);
    assert_eq!(age_s(i64::MAX, 0), 0);
    assert_eq!(age_s(0, i64::MIN), 0);
    // Both ends equal.
    assert_eq!(age_s(i64::MIN, i64::MIN), 0);
    assert_eq!(age_s(i64::MAX, i64::MAX), 0);
}

// ---------------------------------------------------------------------------
// SampleRow::into_values
// ---------------------------------------------------------------------------

fn sample_row(value: Value) -> SampleRow {
    serde_json::from_value(value).expect("valid SampleRow JSON")
}

#[test]
fn sample_row_keeps_every_metric_number_in_metrics_order() {
    let mut map = serde_json::Map::new();
    map.insert("ts".to_owned(), json!(NOW));
    for (i, name) in METRICS.iter().enumerate() {
        map.insert((*name).to_owned(), json!(i as f64 + 0.5));
    }
    let row = sample_row(Value::Object(map));
    assert_eq!(row.ts, NOW);
    let values = row.into_values();
    assert_eq!(values.len(), METRICS.len());
    for (i, name) in METRICS.iter().enumerate() {
        assert_eq!(values.get(*name), Some(&(i as f64 + 0.5)), "{name}");
    }
}

#[test]
fn sample_row_empty_or_nulls_are_omitted() {
    let row = sample_row(json!({ "ts": NOW }));
    assert!(row.into_values().is_empty());

    let row = sample_row(json!({
        "ts": NOW,
        "temperature_celsius": 21.5,
        "humidity_percent": null,
        "pm2_5_mass": null,
    }));
    assert_eq!(
        row.into_values(),
        BTreeMap::from([("temperature_celsius".to_owned(), 21.5)])
    );
}

#[test]
fn sample_row_drops_non_finite_values() {
    let mut row = SampleRow {
        ts: NOW,
        temperature_celsius: Some(21.5),
        humidity_percent: Some(f64::NAN),
        pm2_5_mass: Some(f64::INFINITY),
        pm10_mass: Some(f64::NEG_INFINITY),
        ..SampleRow::default()
    };
    row.case_fan_speed = Some(2897.0);
    assert_eq!(
        row.into_values(),
        BTreeMap::from([
            ("case_fan_speed".to_owned(), 2897.0),
            ("temperature_celsius".to_owned(), 21.5),
        ])
    );
}

#[test]
fn sample_row_json_integers_come_out_as_f64() {
    let row = sample_row(json!({
        "ts": NOW,
        "wifi_rssi": -61,
        "heap_free": 183_000,
        "sps30_device_status": 0,
        "case_fan_speed": 1200,
    }));
    let values = row.into_values();
    assert_eq!(values.get("wifi_rssi"), Some(&-61.0));
    assert_eq!(values.get("heap_free"), Some(&183_000.0));
    assert_eq!(values.get("sps30_device_status"), Some(&0.0));
    assert_eq!(values.get("case_fan_speed"), Some(&1200.0));
    assert_eq!(values.len(), 4);
}

#[test]
fn sample_row_never_includes_ts_extra_or_unknown_columns() {
    let row = sample_row(json!({
        "ts": NOW,
        "extra": "{\"custom\": 3}",
        "temperature_celsius": 20.0,
        "unknown_column": 1.0,
    }));
    assert_eq!(row.extra.as_deref(), Some("{\"custom\": 3}"));
    let values = row.into_values();
    assert!(!values.contains_key("ts"));
    assert!(!values.contains_key("extra"));
    assert!(!values.contains_key("custom"));
    assert!(!values.contains_key("unknown_column"));
    assert_eq!(values.len(), 1);
}

// ---------------------------------------------------------------------------
// merge_extra
// ---------------------------------------------------------------------------

fn merged(extra: &str) -> BTreeMap<String, f64> {
    let mut values = BTreeMap::new();
    merge_extra(&mut values, extra).expect("extra is a JSON object");
    values
}

#[test]
fn merge_extra_adds_numeric_entries() {
    let values = merged(r#"{"co2_ppm": 640.5, "voc_index": 80, "offset": -3, "tiny": 1e-3}"#);
    assert_eq!(
        values,
        BTreeMap::from([
            ("co2_ppm".to_owned(), 640.5),
            ("voc_index".to_owned(), 80.0),
            ("offset".to_owned(), -3.0),
            ("tiny".to_owned(), 0.001),
        ])
    );
}

#[test]
fn merge_extra_keeps_the_existing_entries() {
    let mut values = BTreeMap::from([("temperature_celsius".to_owned(), 21.0)]);
    merge_extra(&mut values, r#"{"co2_ppm": 640}"#).unwrap();
    assert_eq!(values.get("temperature_celsius"), Some(&21.0));
    assert_eq!(values.get("co2_ppm"), Some(&640.0));
    assert_eq!(values.len(), 2);
}

#[test]
fn merge_extra_skips_entries_that_are_not_numbers() {
    let values = merged(
        r#"{
            "ok": 1.5,
            "text": "12",
            "yes": true,
            "no": false,
            "nothing": null,
            "nested": {"a": 1},
            "list": [1, 2, 3]
        }"#,
    );
    assert_eq!(values, BTreeMap::from([("ok".to_owned(), 1.5)]));
}

#[test]
fn merge_extra_skips_metric_names_even_when_the_column_was_null() {
    // The column of a metric is absent from `values`, as if it were NULL.
    let mut values = BTreeMap::new();
    let extra: Value = Value::Object(
        METRICS
            .iter()
            .map(|name| ((*name).to_owned(), json!(99.0)))
            .chain([("custom".to_owned(), json!(7))])
            .collect(),
    );
    merge_extra(&mut values, &extra.to_string()).unwrap();
    assert_eq!(values, BTreeMap::from([("custom".to_owned(), 7.0)]));
}

#[test]
fn merge_extra_does_not_overwrite_a_metric_from_its_column() {
    let mut values = BTreeMap::from([("pm2_5_mass".to_owned(), 12.0)]);
    merge_extra(&mut values, r#"{"pm2_5_mass": 500, "custom": 1}"#).unwrap();
    assert_eq!(values.get("pm2_5_mass"), Some(&12.0));
    assert_eq!(values.get("custom"), Some(&1.0));
}

#[test]
fn merge_extra_skips_an_empty_name() {
    let values = merged(r#"{"": 5, "x": 6}"#);
    assert_eq!(values, BTreeMap::from([("x".to_owned(), 6.0)]));
}

#[test]
fn merge_extra_empty_object_is_ok_and_adds_nothing() {
    let mut values = BTreeMap::new();
    assert_eq!(merge_extra(&mut values, "{}"), Ok(()));
    assert!(values.is_empty());

    let mut values = BTreeMap::from([("wifi_rssi".to_owned(), -60.0)]);
    let before = values.clone();
    assert_eq!(merge_extra(&mut values, " { } "), Ok(()));
    assert_eq!(values, before);
}

#[test]
fn merge_extra_rejects_invalid_json_and_non_objects_without_touching_values() {
    let bad = [
        "",
        "{",
        "not json",
        r#"{"a": 1"#,
        "[1,2]",
        r#""x""#,
        "5",
        "true",
        "null",
        "[]",
    ];
    for extra in bad {
        let mut values = BTreeMap::from([("temperature_celsius".to_owned(), 21.0)]);
        let before = values.clone();
        let result = merge_extra(&mut values, extra);
        let reason = result.expect_err(extra);
        assert!(!reason.is_empty(), "{extra}");
        assert_eq!(values, before, "values changed by {extra:?}");
    }
}

// ---------------------------------------------------------------------------
// sort_events
// ---------------------------------------------------------------------------

fn event(id: i64, ts: i64) -> EventJson {
    EventJson {
        id,
        rule_id: 1,
        device: "aqm-01".to_owned(),
        ts,
        kind: EventKind::Fired,
        value: Some(42.0),
        title: "PM2.5 высокий".to_owned(),
        message: "text".to_owned(),
        priority: Priority::Normal,
        sent_at: None,
        attempts: 0,
        send_error: None,
    }
}

fn ids(events: &[EventJson]) -> Vec<i64> {
    events.iter().map(|e| e.id).collect()
}

#[test]
fn sort_events_newest_ts_first() {
    let mut events = vec![event(1, 100), event(2, 300), event(3, 200)];
    sort_events(&mut events);
    assert_eq!(ids(&events), [2, 3, 1]);
    let ts: Vec<i64> = events.iter().map(|e| e.ts).collect();
    assert_eq!(ts, [300, 200, 100]);
}

#[test]
fn sort_events_equal_ts_higher_id_first() {
    let mut events = vec![event(3, 100), event(8, 100), event(5, 100)];
    sort_events(&mut events);
    assert_eq!(ids(&events), [8, 5, 3]);
}

#[test]
fn sort_events_later_recorded_with_earlier_ts_sorts_after() {
    // Id 9 was recorded after id 5 but happened before it.
    let mut events = vec![event(9, 50), event(5, 100)];
    sort_events(&mut events);
    assert_eq!(ids(&events), [5, 9]);

    // Mixed: ts decides first, id breaks the ties.
    let mut events = vec![
        event(10, 100),
        event(12, 90),
        event(11, 100),
        event(7, 120),
        event(13, 90),
    ];
    sort_events(&mut events);
    assert_eq!(ids(&events), [7, 11, 10, 13, 12]);
}

#[test]
fn sort_events_empty_single_and_sorted_input() {
    let mut none: Vec<EventJson> = Vec::new();
    sort_events(&mut none);
    assert!(none.is_empty());

    let mut one = vec![event(1, 5)];
    sort_events(&mut one);
    assert_eq!(ids(&one), [1]);

    let mut sorted = vec![event(4, 300), event(3, 300), event(2, 200)];
    sort_events(&mut sorted);
    assert_eq!(ids(&sorted), [4, 3, 2]);

    // Newest by id first, as the SQL returns them: re-ordered by ts.
    let mut by_id = vec![event(30, 10), event(20, 40), event(10, 20)];
    sort_events(&mut by_id);
    assert_eq!(ids(&by_id), [20, 10, 30]);
}
