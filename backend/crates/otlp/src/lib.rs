//! Parses the firmware's OTLP/HTTP JSON packet into an `aqm_model::Batch`.
//!
//! The packet shape is the one `otlp_payload.h` writes: one resource with
//! `service.version`, one scope, one gauge per metric with one datapoint that
//! carries the attributes `location` and `device_id`, `asDouble` and
//! `timeUnixNano`. The parser also accepts what any OTLP/JSON sender may write:
//! several `resourceMetrics`, `scopeMetrics` and `dataPoints`, `sum` as well as
//! `gauge`, `asInt` as well as `asDouble`, numbers as JSON numbers or as decimal
//! strings, `null` anywhere, and fields it does not know.
//!
//! Rules where a packet is not the simple case (packet order means the order of
//! the datapoints in the body):
//! - A datapoint counts only if it has a finite value. `null` (ArduinoJson's
//!   NaN and infinity), a non-numeric string, a value of another JSON type, or
//!   the OTLP flag "no recorded value" make it absent.
//! - The packet's device is the `device_id` of the first counted datapoint that
//!   has one. Counted datapoints naming another device are skipped, so one row
//!   never mixes two devices. Datapoints without `device_id` belong to the
//!   packet's device.
//! - The first value of a metric name wins; later ones are ignored.
//! - `location` is taken from the first stored datapoint that has one,
//!   `firmware` from the resource of the first stored datapoint whose resource
//!   has `service.version`. Empty strings count as absent.
//! - The sample time is the first non-zero `timeUnixNano` among the stored
//!   datapoints, in whole seconds. If it is missing or differs from `now` by
//!   more than `MAX_CLOCK_SKEW_S`, `now` is used.
//!
//! Pure: no clock, no IO. Never panics, whatever the input.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;

use aqm_model::{metric_index, Batch, DEFAULT_DEVICE_KEY, MAX_CLOCK_SKEW_S, METRIC_COUNT};
use serde::de::{self, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize, Serializer};

/// Why a body was refused. The caller answers 400 for every variant and logs
/// the `Display` text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    /// The body is not JSON, or its OTLP structure has a wrong JSON type
    /// (for example `"resourceMetrics": 5`). Holds the JSON parser's message.
    Malformed(String),
    /// The body parsed, but no datapoint carries a usable value.
    NoValues,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::Malformed(reason) => write!(f, "body is not an OTLP/JSON packet: {reason}"),
            ParseError::NoValues => f.write_str("packet carries no usable metric value"),
        }
    }
}

impl std::error::Error for ParseError {}

/// Parses one packet. `now` is the server time in Unix seconds, used for the
/// clock rule.
pub fn parse(body: &[u8], now: i64) -> Result<Batch, ParseError> {
    let request: Request<'_> =
        serde_json::from_slice(body).map_err(|e| ParseError::Malformed(e.to_string()))?;

    let mut values: [Option<f64>; METRIC_COUNT] = [None; METRIC_COUNT];
    let mut extra: Vec<(String, f64)> = Vec::new();
    let mut extra_names: BTreeSet<&str> = BTreeSet::new();
    let mut device: Option<&str> = None;
    let mut location: Option<&str> = None;
    let mut firmware: Option<&str> = None;
    let mut device_nanos: Option<u64> = None;
    let mut stored_any = false;

    for rm in flat(&request.resource_metrics) {
        let resource_version = rm
            .resource
            .as_ref()
            .and_then(|r| string_attribute(&r.attributes, "service.version"));

        for sm in flat(&rm.scope_metrics) {
            for metric in flat(&sm.metrics) {
                let name = match metric.name.as_deref() {
                    Some(name) if !name.is_empty() => name,
                    _ => continue,
                };
                let known = metric_index(name);
                let points = [&metric.gauge, &metric.sum]
                    .into_iter()
                    .flat_map(|points| points.iter())
                    .flat_map(|points| flat(&points.data_points));

                for dp in points {
                    let Some(value) = dp.value() else { continue };

                    if let Some(id) = string_attribute(&dp.attributes, "device_id") {
                        match device {
                            None => device = Some(id),
                            Some(packet_device) if packet_device != id => continue,
                            Some(_) => {}
                        }
                    }

                    match known {
                        Some(index) => {
                            if values[index].is_some() {
                                continue;
                            }
                            values[index] = Some(value);
                        }
                        None => {
                            if !extra_names.insert(name) {
                                continue;
                            }
                            extra.push((name.to_owned(), value));
                        }
                    }

                    stored_any = true;
                    if location.is_none() {
                        location = string_attribute(&dp.attributes, "location");
                    }
                    if firmware.is_none() {
                        firmware = resource_version;
                    }
                    if device_nanos.is_none() {
                        device_nanos = dp.time_unix_nano.as_unix_nanos();
                    }
                }
            }
        }
    }

    if !stored_any {
        return Err(ParseError::NoValues);
    }

    Ok(Batch {
        device_key: device.unwrap_or(DEFAULT_DEVICE_KEY).to_owned(),
        location: location.map(str::to_owned),
        firmware: firmware.map(str::to_owned),
        ts: sample_time(device_nanos, now),
        values,
        extra,
    })
}

/// The `samples.extra` column: a JSON object of the unknown metrics in packet
/// order, for example `{"co2_ppm":612.0}`. `None` when there are none.
pub fn extra_json(batch: &Batch) -> Option<String> {
    if batch.extra.is_empty() {
        return None;
    }
    serde_json::to_string(&ExtraMap(&batch.extra)).ok()
}

/// Serializes the pairs as one JSON object, keeping their order.
struct ExtraMap<'a>(&'a [(String, f64)]);

impl Serialize for ExtraMap<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().map(|(name, value)| (name, value)))
    }
}

/// Applies the clock rule to the device time.
fn sample_time(device_nanos: Option<u64>, now: i64) -> i64 {
    // u64::MAX / 1e9 is about 1.8e10, so the cast cannot wrap.
    let device_s = device_nanos.map(|nanos| (nanos / 1_000_000_000) as i64);
    match device_s {
        Some(ts) if ts.abs_diff(now) <= MAX_CLOCK_SKEW_S.unsigned_abs() => ts,
        _ => now,
    }
}

/// Items of a repeated field that may be missing or `null`.
fn flat<T>(items: &Option<Vec<T>>) -> std::slice::Iter<'_, T> {
    items.as_deref().unwrap_or(&[]).iter()
}

/// The first non-empty `stringValue` of the attribute `key`.
fn string_attribute<'b>(attributes: &'b Option<Vec<KeyValue<'_>>>, key: &str) -> Option<&'b str> {
    flat(attributes)
        .find(|kv| kv.key.as_deref() == Some(key))
        .and_then(|kv| kv.value.as_ref())
        .and_then(|v| v.string_value.as_deref())
        .filter(|s| !s.is_empty())
}

// ---------------------------------------------------------------------------
// OTLP/JSON shapes: only the fields the parser reads; serde skips the others.
// Repeated and message fields are `Option` because protobuf JSON allows `null`.
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request<'a> {
    #[serde(borrow, default)]
    resource_metrics: Option<Vec<ResourceMetrics<'a>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResourceMetrics<'a> {
    #[serde(borrow, default)]
    resource: Option<Resource<'a>>,
    #[serde(borrow, default)]
    scope_metrics: Option<Vec<ScopeMetrics<'a>>>,
}

#[derive(Deserialize)]
struct Resource<'a> {
    #[serde(borrow, default)]
    attributes: Option<Vec<KeyValue<'a>>>,
}

#[derive(Deserialize)]
struct ScopeMetrics<'a> {
    #[serde(borrow, default)]
    metrics: Option<Vec<Metric<'a>>>,
}

#[derive(Deserialize)]
struct Metric<'a> {
    #[serde(borrow, default)]
    name: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    gauge: Option<NumberPoints<'a>>,
    #[serde(borrow, default)]
    sum: Option<NumberPoints<'a>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NumberPoints<'a> {
    #[serde(borrow, default)]
    data_points: Option<Vec<DataPoint<'a>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DataPoint<'a> {
    #[serde(borrow, default)]
    attributes: Option<Vec<KeyValue<'a>>>,
    #[serde(default)]
    as_double: Num,
    #[serde(default)]
    as_int: Num,
    #[serde(default)]
    time_unix_nano: Num,
    #[serde(default)]
    flags: Num,
}

/// `DataPointFlags.FLAG_NO_RECORDED_VALUE`.
const FLAG_NO_RECORDED_VALUE: u64 = 1;

impl DataPoint<'_> {
    /// The finite value of the datapoint, `asDouble` before `asInt`.
    fn value(&self) -> Option<f64> {
        if let Num::UInt(flags) = self.flags {
            if flags & FLAG_NO_RECORDED_VALUE != 0 {
                return None;
            }
        }
        self.as_double
            .as_finite()
            .or_else(|| self.as_int.as_finite())
    }
}

#[derive(Deserialize)]
struct KeyValue<'a> {
    #[serde(borrow, default)]
    key: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    value: Option<AnyValue<'a>>,
}

/// OTLP `AnyValue`; only `stringValue` is read.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnyValue<'a> {
    #[serde(borrow, default)]
    string_value: Option<Cow<'a, str>>,
}

// ---------------------------------------------------------------------------
// Numbers: OTLP/JSON writes 64-bit integers as decimal strings, doubles as JSON
// numbers, and some senders write either way. Any JSON value is accepted here;
// what is not a number becomes `Absent` instead of failing the whole body.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Num {
    #[default]
    Absent,
    UInt(u64),
    Int(i64),
    Float(f64),
}

impl Num {
    fn from_text(text: &str) -> Num {
        let text = text.trim();
        if let Ok(n) = text.parse::<u64>() {
            Num::UInt(n)
        } else if let Ok(n) = text.parse::<i64>() {
            Num::Int(n)
        } else if let Ok(f) = text.parse::<f64>() {
            Num::Float(f)
        } else {
            Num::Absent
        }
    }

    fn as_finite(self) -> Option<f64> {
        let value = match self {
            Num::Absent => return None,
            Num::UInt(n) => n as f64,
            Num::Int(n) => n as f64,
            Num::Float(f) => f,
        };
        value.is_finite().then_some(value)
    }

    /// A non-zero Unix time in nanoseconds; integers only, so no precision is
    /// lost before the division to seconds. Zero means "unset" in OTLP.
    fn as_unix_nanos(self) -> Option<u64> {
        match self {
            Num::UInt(n) if n > 0 => Some(n),
            // A whole-number float (a sender that wrote 1.7e18): exact enough
            // for seconds. `as` saturates, so no overflow.
            Num::Float(f) if f.is_finite() && f >= 1.0 => Some(f as u64),
            _ => None,
        }
    }
}

impl<'de> Deserialize<'de> for Num {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(NumVisitor)
    }
}

struct NumVisitor;

impl<'de> Visitor<'de> for NumVisitor {
    type Value = Num;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a number, a numeric string or null")
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Num, E> {
        Ok(Num::UInt(v))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Num, E> {
        Ok(if v >= 0 {
            Num::UInt(v as u64)
        } else {
            Num::Int(v)
        })
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Num, E> {
        Ok(Num::Float(v))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Num, E> {
        Ok(Num::from_text(v))
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Num, E> {
        Ok(Num::Absent)
    }

    fn visit_unit<E: de::Error>(self) -> Result<Num, E> {
        Ok(Num::Absent)
    }

    fn visit_none<E: de::Error>(self) -> Result<Num, E> {
        Ok(Num::Absent)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Num, D::Error> {
        deserializer.deserialize_any(NumVisitor)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Num, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(Num::Absent)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Num, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(Num::Absent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aqm_model::METRICS;

    const GOLDEN: &[u8] = include_bytes!("../../../../test/otlp_payload_golden.json");
    const FULL: &[u8] = include_bytes!("../tests/fixtures/full_packet.json");
    const NULL_VALUES: &[u8] = include_bytes!("../tests/fixtures/null_values_packet.json");

    fn value(batch: &Batch, name: &str) -> Option<f64> {
        batch.values[metric_index(name).expect("known metric")]
    }

    #[test]
    fn golden_packet_from_firmware_test() {
        let now = 1_700_000_000 + 30;
        let batch = parse(GOLDEN, now).expect("golden parses");
        assert_eq!(batch.device_key, "test-device");
        assert_eq!(batch.location.as_deref(), Some("test_room"));
        assert_eq!(batch.firmware.as_deref(), Some("1.0.0"));
        assert_eq!(batch.ts, 1_700_000_000);
        assert!(batch.extra.is_empty());
        assert_eq!(batch.values.iter().filter(|v| v.is_some()).count(), 11);
        assert_eq!(value(&batch, "temperature_celsius"), Some(23.45));
        assert_eq!(value(&batch, "typical_particle_size"), Some(0.62));
        for absent in [
            "pm4_0_count",
            "sps30_fan_cleaning_age",
            "sps30_device_status",
            "case_fan_speed",
            "wifi_rssi",
            "heap_free",
        ] {
            assert_eq!(value(&batch, absent), None, "{absent}");
        }

        // Device clock off by more than the allowed skew: server time is used.
        let far = 1_700_000_000 + MAX_CLOCK_SKEW_S + 1;
        assert_eq!(parse(GOLDEN, far).unwrap().ts, far);
        let edge = 1_700_000_000 + MAX_CLOCK_SKEW_S;
        assert_eq!(parse(GOLDEN, edge).unwrap().ts, 1_700_000_000);
    }

    #[test]
    fn full_packet_fills_every_column() {
        let batch = parse(FULL, 1_796_126_400).expect("full packet parses");
        assert!(
            batch.values.iter().all(Option::is_some),
            "{:?}",
            batch.values
        );
        assert!(batch.extra.is_empty());
        assert_eq!(extra_json(&batch), None);
        let expected = [
            23.45, 41.2, 1.23, 2.34, 3.45, 4.56, 10.1, 12.2, 13.3, 13.4, 13.5, 0.62, 12.5, 0.0,
            1450.0, -61.0, 182344.0,
        ];
        for (i, want) in expected.iter().enumerate() {
            assert_eq!(batch.values[i], Some(*want), "{}", METRICS[i]);
        }
        assert_eq!(batch.ts, 1_796_126_400);
        assert_eq!(batch.device_key, "test-device");
    }

    #[test]
    fn nulls_absent_and_unknown_metric_kept() {
        let batch = parse(NULL_VALUES, 1_796_126_400).expect("parses");
        assert_eq!(batch.device_key, DEFAULT_DEVICE_KEY);
        assert_eq!(batch.location, None);
        assert_eq!(value(&batch, "temperature_celsius"), None);
        assert_eq!(value(&batch, "humidity_percent"), None);
        assert_eq!(value(&batch, "wifi_rssi"), None);
        assert_eq!(value(&batch, "pm2_5_mass"), Some(2.34));
        assert_eq!(batch.extra, vec![("co2_ppm".to_owned(), 612.0)]);
        assert_eq!(extra_json(&batch).as_deref(), Some(r#"{"co2_ppm":612.0}"#));
    }

    #[test]
    fn errors() {
        let all_null = br#"{"resourceMetrics":[{"scopeMetrics":[{"metrics":[
            {"name":"pm2_5_mass","gauge":{"dataPoints":[{"asDouble":null}]}}]}]}]}"#;
        assert_eq!(parse(all_null, 0), Err(ParseError::NoValues));
        assert_eq!(parse(b"{}", 0), Err(ParseError::NoValues));
        assert!(matches!(
            parse(b"not json", 0),
            Err(ParseError::Malformed(_))
        ));
        assert!(matches!(
            parse(br#"{"resourceMetrics":5}"#, 0),
            Err(ParseError::Malformed(_))
        ));
    }
}
