//! Shared helpers for the integration tests of `aqm-otlp`.
//!
//! Packets are built as text and shaped like the firmware's: one resource with
//! `service.version`, one scope, gauges with datapoints.
#![allow(dead_code)]

use aqm_model::{metric_index, Batch};
use aqm_otlp::{parse, ParseError};

/// The firmware's own stored packet (read-only, 11 metrics, time 1700000000 s).
pub const GOLDEN: &[u8] = include_bytes!("../../../../../firmware/test/otlp_payload_golden.json");
/// All 17 metrics, time 1796126400 s.
pub const FULL: &[u8] = include_bytes!("../fixtures/full_packet.json");
/// Null values, one unknown metric `co2_ppm`, no attributes.
pub const NULL_VALUES: &[u8] = include_bytes!("../fixtures/null_values_packet.json");

/// Server time used by most tests; the crate fixtures were written at this second.
pub const NOW: i64 = 1_796_126_400;
/// `NOW` as the OTLP `timeUnixNano` text.
pub const NOW_NANOS: &str = "1796126400000000000";

/// Value of a known metric by name.
pub fn value(batch: &Batch, name: &str) -> Option<f64> {
    batch.values[metric_index(name).expect("known metric")]
}

/// Number of known metrics that carry a value.
pub fn present(batch: &Batch) -> usize {
    batch.values.iter().filter(|v| v.is_some()).count()
}

/// Parses a text body at `NOW`.
pub fn try_parse(body: &str) -> Result<Batch, ParseError> {
    parse(body.as_bytes(), NOW)
}

/// Parses a text body at `NOW` and expects success.
pub fn ok(body: &str) -> Batch {
    try_parse(body).unwrap_or_else(|e| panic!("body must parse: {e}\n{body}"))
}

/// `[{"key":..,"value":{"stringValue":..}},..]`; keys and values are inserted
/// as written, so they may hold JSON escapes.
pub fn attrs(list: &[(&str, &str)]) -> String {
    let items: Vec<String> = list
        .iter()
        .map(|(k, v)| format!(r#"{{"key":"{k}","value":{{"stringValue":"{v}"}}}}"#))
        .collect();
    format!("[{}]", items.join(","))
}

/// Datapoint with a raw JSON `asDouble` and the time `NOW`.
pub fn dp(value: &str) -> String {
    format!(r#"{{"asDouble":{value},"timeUnixNano":"{NOW_NANOS}"}}"#)
}

/// Datapoint with a raw JSON `asDouble` and a time given as nanoseconds text.
pub fn dp_at(value: &str, nanos: &str) -> String {
    format!(r#"{{"asDouble":{value},"timeUnixNano":"{nanos}"}}"#)
}

/// Datapoint with string attributes, a raw JSON `asDouble` and the time `NOW`.
pub fn dp_attrs(attributes: &[(&str, &str)], value: &str) -> String {
    format!(
        r#"{{"attributes":{},"asDouble":{value},"timeUnixNano":"{NOW_NANOS}"}}"#,
        attrs(attributes)
    )
}

/// Datapoint with the device attribute only.
pub fn dp_dev(device: &str, value: &str) -> String {
    dp_attrs(&[("device_id", device)], value)
}

/// One gauge metric. `name` is inserted as written (may hold JSON escapes).
pub fn metric(name: &str, points: &[String]) -> String {
    format!(
        r#"{{"name":"{name}","gauge":{{"dataPoints":[{}]}}}}"#,
        points.join(",")
    )
}

/// Gauge metric with one datapoint `dp(value)`.
pub fn simple(name: &str, value: &str) -> String {
    metric(name, &[dp(value)])
}

/// `{"metrics":[..]}`.
pub fn scope(metrics: &[String]) -> String {
    format!(r#"{{"metrics":[{}]}}"#, metrics.join(","))
}

/// Resource JSON with `service.name` and `service.version`.
pub fn resource(version: &str) -> String {
    format!(
        r#"{{"attributes":[{{"key":"service.name","value":{{"stringValue":"air-quality-monitor"}}}},{{"key":"service.version","value":{{"stringValue":"{version}"}}}}]}}"#
    )
}

/// One `resourceMetrics` element. `resource_json` is raw JSON (may be `null`).
pub fn rm(resource_json: &str, scopes: &[String]) -> String {
    format!(
        r#"{{"resource":{resource_json},"scopeMetrics":[{}]}}"#,
        scopes.join(",")
    )
}

/// The whole request from `resourceMetrics` elements.
pub fn wrap(rms: &[String]) -> String {
    format!(r#"{{"resourceMetrics":[{}]}}"#, rms.join(","))
}

/// The usual packet: one resource (version "1.0.0"), one scope.
pub fn packet(metrics: &[String]) -> String {
    wrap(&[rm(&resource("1.0.0"), &[scope(metrics)])])
}

/// A known good metric (`pm2_5_mass` = 2.5), used to check that odd
/// neighbours do not disturb it.
pub fn good_metric() -> String {
    simple("pm2_5_mass", "2.5")
}
