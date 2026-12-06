//! Scope items 9-10: devices, location and firmware.

mod common;

use aqm_model::DEFAULT_DEVICE_KEY;
use common::*;

/// Datapoint with the given string attributes, a raw value and a time 100 s
/// before `NOW`.
fn dp_old(attributes: &[(&str, &str)], value: &str) -> String {
    format!(
        r#"{{"attributes":{},"asDouble":{value},"timeUnixNano":"1796126300000000000"}}"#,
        attrs(attributes)
    )
}

/// Gauge with one datapoint of `device` and a raw value.
fn simple_dev(name: &str, device: &str, value: &str) -> String {
    metric(name, &[dp_dev(device, value)])
}

// ---------------------------------------------------------------------------
// Item 9: devices.
// ---------------------------------------------------------------------------

#[test]
fn second_device_is_skipped() {
    let body = packet(&[
        simple_dev("temperature_celsius", "a", "20"),
        // Device "b": value, location, time and an unknown metric must all be dropped.
        metric(
            "humidity_percent",
            &[dp_old(&[("device_id", "b"), ("location", "loc_b")], "50")],
        ),
        metric("co2_ppm", &[dp_dev("b", "600")]),
        simple_dev("pm2_5_mass", "a", "2.5"),
    ]);
    let batch = ok(&body);
    assert_eq!(batch.device_key, "a");
    assert_eq!(value(&batch, "temperature_celsius"), Some(20.0));
    assert_eq!(value(&batch, "humidity_percent"), None);
    assert_eq!(value(&batch, "pm2_5_mass"), Some(2.5));
    assert!(batch.extra.is_empty(), "{:?}", batch.extra);
    assert_eq!(batch.location, None, "b's location must not leak");
    assert_eq!(batch.ts, NOW, "b's time must not be used");
}

#[test]
fn first_device_wins_in_either_order() {
    let body = packet(&[
        simple_dev("humidity_percent", "b", "50"),
        simple_dev("temperature_celsius", "a", "20"),
    ]);
    let batch = ok(&body);
    assert_eq!(batch.device_key, "b");
    assert_eq!(value(&batch, "humidity_percent"), Some(50.0));
    assert_eq!(value(&batch, "temperature_celsius"), None);
}

#[test]
fn second_device_in_the_same_metric_is_skipped() {
    let body = packet(&[metric("pm2_5_mass", &[dp_dev("b", "1"), dp_dev("a", "2")])]);
    let batch = ok(&body);
    assert_eq!(batch.device_key, "b");
    assert_eq!(value(&batch, "pm2_5_mass"), Some(1.0));

    // Same metric, the packet's device first: its value stays.
    let body = packet(&[metric("pm2_5_mass", &[dp_dev("a", "1"), dp_dev("b", "2")])]);
    assert_eq!(value(&ok(&body), "pm2_5_mass"), Some(1.0));
}

#[test]
fn datapoint_without_device_after_a_is_stored() {
    let body = packet(&[
        simple_dev("temperature_celsius", "a", "20"),
        simple("humidity_percent", "50"),
        metric(
            "co2_ppm",
            &[r#"{"attributes":[],"asDouble":600}"#.to_owned()],
        ),
    ]);
    let batch = ok(&body);
    assert_eq!(batch.device_key, "a");
    assert_eq!(value(&batch, "humidity_percent"), Some(50.0));
    assert_eq!(batch.extra, vec![("co2_ppm".to_owned(), 600.0)]);
}

#[test]
fn datapoint_without_device_before_a_is_stored_too() {
    let body = packet(&[
        simple("humidity_percent", "50"),
        simple_dev("temperature_celsius", "a", "20"),
    ]);
    let batch = ok(&body);
    assert_eq!(batch.device_key, "a");
    assert_eq!(value(&batch, "humidity_percent"), Some(50.0));
}

#[test]
fn datapoint_with_null_value_does_not_set_the_device() {
    // First datapoint names "x" but has no value; the next one names "y".
    let body = packet(&[
        metric("temperature_celsius", &[dp_dev("x", "null")]),
        simple_dev("humidity_percent", "y", "50"),
    ]);
    let batch = ok(&body);
    assert_eq!(batch.device_key, "y");
    assert_eq!(value(&batch, "humidity_percent"), Some(50.0));

    // Only the null one names a device: the key is the default.
    let body = packet(&[
        metric("temperature_celsius", &[dp_dev("x", "null")]),
        simple("humidity_percent", "50"),
    ]);
    let batch = ok(&body);
    assert_eq!(batch.device_key, DEFAULT_DEVICE_KEY);
    assert_eq!(value(&batch, "humidity_percent"), Some(50.0));
}

#[test]
fn flagged_datapoint_does_not_set_the_device() {
    let flagged = r#"{"attributes":[{"key":"device_id","value":{"stringValue":"x"}}],"asDouble":1,"flags":1}"#;
    let body = packet(&[
        metric("temperature_celsius", &[flagged.to_owned()]),
        simple_dev("humidity_percent", "y", "50"),
    ]);
    assert_eq!(ok(&body).device_key, "y");
}

#[test]
fn no_device_id_gives_the_default_key() {
    let batch = ok(&packet(&[simple("pm2_5_mass", "2.5")]));
    assert_eq!(batch.device_key, DEFAULT_DEVICE_KEY);
}

#[test]
fn empty_device_id_gives_the_default_key() {
    let batch = ok(&packet(&[simple_dev("pm2_5_mass", "", "2.5")]));
    assert_eq!(batch.device_key, DEFAULT_DEVICE_KEY);
    assert_eq!(value(&batch, "pm2_5_mass"), Some(2.5));
}

#[test]
fn empty_device_id_counts_as_no_device() {
    // After "a": stored.
    let body = packet(&[
        simple_dev("temperature_celsius", "a", "20"),
        simple_dev("humidity_percent", "", "50"),
    ]);
    let batch = ok(&body);
    assert_eq!(batch.device_key, "a");
    assert_eq!(value(&batch, "humidity_percent"), Some(50.0));

    // Before "a": stored, and does not become the device.
    let body = packet(&[
        simple_dev("humidity_percent", "", "50"),
        simple_dev("temperature_celsius", "a", "20"),
    ]);
    let batch = ok(&body);
    assert_eq!(batch.device_key, "a");
    assert_eq!(value(&batch, "humidity_percent"), Some(50.0));
}

#[test]
fn non_string_device_id_gives_the_default_key() {
    let point = r#"{"attributes":[{"key":"device_id","value":{"intValue":"7"}}],"asDouble":2.5}"#;
    let batch = ok(&packet(&[metric("pm2_5_mass", &[point.to_owned()])]));
    assert_eq!(batch.device_key, DEFAULT_DEVICE_KEY);
}

// ---------------------------------------------------------------------------
// Item 10: location and firmware.
// ---------------------------------------------------------------------------

#[test]
fn location_comes_from_the_first_stored_datapoint_that_has_one() {
    let body = packet(&[
        simple("temperature_celsius", "20"), // stored, no location
        metric("humidity_percent", &[dp_attrs(&[("location", "L2")], "50")]),
        metric("pm2_5_mass", &[dp_attrs(&[("location", "L3")], "2.5")]),
    ]);
    assert_eq!(ok(&body).location.as_deref(), Some("L2"));
}

#[test]
fn location_of_a_datapoint_that_is_not_stored_is_ignored() {
    // A null value, a flagged value and a duplicate of a stored metric carry
    // other locations; only the stored datapoint counts.
    let flagged = r#"{"attributes":[{"key":"location","value":{"stringValue":"flagged"}}],"asDouble":1,"flags":1}"#;
    let body = packet(&[
        metric(
            "temperature_celsius",
            &[dp_attrs(&[("location", "null_value")], "null")],
        ),
        metric("humidity_percent", &[flagged.to_owned()]),
        simple("pm2_5_mass", "2.5"),
        metric("pm2_5_mass", &[dp_attrs(&[("location", "duplicate")], "9")]),
        metric("pm10_mass", &[dp_attrs(&[("location", "real")], "4")]),
    ]);
    let batch = ok(&body);
    assert_eq!(value(&batch, "pm2_5_mass"), Some(2.5));
    assert_eq!(batch.location.as_deref(), Some("real"));
}

#[test]
fn location_comes_from_an_unknown_metric_too() {
    let body = packet(&[metric(
        "co2_ppm",
        &[dp_attrs(&[("location", "hall")], "600")],
    )]);
    assert_eq!(ok(&body).location.as_deref(), Some("hall"));
}

#[test]
fn empty_and_non_string_locations_count_as_absent() {
    let int_location =
        r#"{"attributes":[{"key":"location","value":{"intValue":"5"}}],"asDouble":1}"#;
    let empty_location = dp_attrs(&[("location", "")], "2");
    let body = packet(&[
        metric("temperature_celsius", &[int_location.to_owned()]),
        metric("humidity_percent", &[empty_location]),
        metric("pm2_5_mass", &[dp_attrs(&[("location", "ok")], "3")]),
    ]);
    assert_eq!(ok(&body).location.as_deref(), Some("ok"));

    // Nothing better follows: absent.
    let body = packet(&[
        metric("temperature_celsius", &[int_location.to_owned()]),
        metric("humidity_percent", &[dp_attrs(&[("location", "")], "2")]),
    ]);
    assert_eq!(ok(&body).location, None);

    // A non-string value of another kind.
    for raw in [
        r#"{"doubleValue":1.5}"#,
        r#"{"boolValue":true}"#,
        "null",
        "{}",
    ] {
        let point =
            format!(r#"{{"attributes":[{{"key":"location","value":{raw}}}],"asDouble":1}}"#);
        let batch = ok(&packet(&[metric("pm2_5_mass", &[point])]));
        assert_eq!(batch.location, None, "{raw}");
    }
}

#[test]
fn firmware_comes_from_the_resource_of_the_first_stored_datapoint_that_has_one() {
    // Both resources have a version: the first one wins.
    let body = wrap(&[
        rm(
            &resource("1.0.0"),
            &[scope(&[simple("temperature_celsius", "20")])],
        ),
        rm(
            &resource("2.0.0"),
            &[scope(&[simple("humidity_percent", "50")])],
        ),
    ]);
    assert_eq!(ok(&body).firmware.as_deref(), Some("1.0.0"));

    // The first resource has no version: the second one is used.
    let no_version = r#"{"attributes":[{"key":"service.name","value":{"stringValue":"x"}}]}"#;
    let body = wrap(&[
        rm(no_version, &[scope(&[simple("temperature_celsius", "20")])]),
        rm(
            &resource("2.0.0"),
            &[scope(&[simple("humidity_percent", "50")])],
        ),
    ]);
    assert_eq!(ok(&body).firmware.as_deref(), Some("2.0.0"));

    // No resource at all in the first element.
    let body = wrap(&[
        rm("null", &[scope(&[simple("temperature_celsius", "20")])]),
        rm(
            &resource("2.0.0"),
            &[scope(&[simple("humidity_percent", "50")])],
        ),
    ]);
    assert_eq!(ok(&body).firmware.as_deref(), Some("2.0.0"));
}

#[test]
fn firmware_of_a_resource_without_stored_datapoints_is_ignored() {
    let no_version = r#"{"attributes":[]}"#;

    // A null value is not stored.
    let body = wrap(&[
        rm(
            &resource("1.0.0"),
            &[scope(&[simple("temperature_celsius", "null")])],
        ),
        rm(
            &resource("2.0.0"),
            &[scope(&[simple("humidity_percent", "50")])],
        ),
    ]);
    assert_eq!(ok(&body).firmware.as_deref(), Some("2.0.0"));

    // A flagged value is not stored.
    let flagged = r#"{"asDouble":1,"flags":1}"#.to_owned();
    let body = wrap(&[
        rm(
            &resource("1.0.0"),
            &[scope(&[metric("temperature_celsius", &[flagged])])],
        ),
        rm(
            &resource("2.0.0"),
            &[scope(&[simple("humidity_percent", "50")])],
        ),
    ]);
    assert_eq!(ok(&body).firmware.as_deref(), Some("2.0.0"));

    // A datapoint of another device is not stored.
    let body = wrap(&[
        rm(
            no_version,
            &[scope(&[simple_dev("temperature_celsius", "a", "20")])],
        ),
        rm(
            &resource("2.0.0"),
            &[scope(&[simple_dev("humidity_percent", "b", "50")])],
        ),
        rm(&resource("3.0.0"), &[scope(&[simple("pm2_5_mass", "2.5")])]),
    ]);
    assert_eq!(ok(&body).firmware.as_deref(), Some("3.0.0"));

    // A duplicate of a stored metric is not stored.
    let body = wrap(&[
        rm(no_version, &[scope(&[simple("temperature_celsius", "20")])]),
        rm(
            &resource("2.0.0"),
            &[scope(&[simple("temperature_celsius", "21")])],
        ),
        rm(
            &resource("3.0.0"),
            &[scope(&[simple("humidity_percent", "50")])],
        ),
    ]);
    assert_eq!(ok(&body).firmware.as_deref(), Some("3.0.0"));
}

#[test]
fn empty_and_non_string_firmware_count_as_absent() {
    let scopes = [scope(&[simple("pm2_5_mass", "2.5")])];
    let cases = [
        r#"{"attributes":[{"key":"service.version","value":{"intValue":"1"}}]}"#,
        r#"{"attributes":[{"key":"service.version","value":{"stringValue":""}}]}"#,
        r#"{"attributes":[{"key":"service.version","value":{"doubleValue":1.5}}]}"#,
        r#"{"attributes":[{"key":"service.version"}]}"#,
        r#"{"attributes":[]}"#,
        "{}",
        "null",
    ];
    for resource_json in cases {
        let batch = ok(&wrap(&[rm(resource_json, &scopes)]));
        assert_eq!(batch.firmware, None, "{resource_json}");
        assert_eq!(value(&batch, "pm2_5_mass"), Some(2.5));
    }

    // An absent version in the first resource does not block the next one.
    let body = wrap(&[
        rm(
            r#"{"attributes":[{"key":"service.version","value":{"intValue":"1"}}]}"#,
            &scopes,
        ),
        rm(
            &resource("2.0.0"),
            &[scope(&[simple("humidity_percent", "50")])],
        ),
    ]);
    assert_eq!(ok(&body).firmware.as_deref(), Some("2.0.0"));
}
