//! Inputs for the CPU benchmarks: packets (real and hostile), rule sets, the
//! rows D1 would return, and the cron run's pure loop.

use std::collections::HashMap;

use aqm_alerts::RULE_TITLE_MAX_CHARS;
use aqm_model::{
    AlertState, Op, Priority, Rule, RuleKind, RuleState, Step, MAX_BODY_BYTES, METRICS,
};
use aqm_worker::cron;
use serde_json::{json, Value};

/// The crate fixture with all 17 metrics (5.1 KB).
pub const FULL_PACKET: &[u8] = include_bytes!("../../otlp/tests/fixtures/full_packet.json");

/// The firmware's golden packet (`firmware/test/otlp_payload_golden.json`, 3.4 KB).
pub const GOLDEN_PACKET: &[u8] =
    include_bytes!("../../../../firmware/test/otlp_payload_golden.json");

/// Sample time of `FULL_PACKET`.
pub const FULL_PACKET_TS: i64 = 1_796_126_400;

/// Sample time of `GOLDEN_PACKET`.
pub const GOLDEN_PACKET_TS: i64 = 1_700_000_000;

/// Server time for `FULL_PACKET`: 42 s later, inside the clock rule.
pub const NOW: i64 = FULL_PACKET_TS + 42;

/// The device row id of the packets' device.
pub const DEVICE_ID: i64 = 1;

/// Values of `FULL_PACKET` by metric name (the threshold rules fire on them).
pub const FULL_PACKET_VALUES: [(&str, f64); 17] = [
    ("temperature_celsius", 23.45),
    ("humidity_percent", 41.2),
    ("pm1_0_mass", 1.23),
    ("pm2_5_mass", 2.34),
    ("pm4_0_mass", 3.45),
    ("pm10_mass", 4.56),
    ("pm0_5_count", 10.1),
    ("pm1_0_count", 12.2),
    ("pm2_5_count", 13.3),
    ("pm4_0_count", 13.4),
    ("pm10_count", 13.5),
    ("typical_particle_size", 0.62),
    ("sps30_fan_cleaning_age", 12.5),
    ("sps30_device_status", 0.0),
    ("wifi_rssi", -61.0),
    ("heap_free", 182_344.0),
    ("case_fan_speed", 1450.0),
];

// ---------------------------------------------------------------------------
// Packets
// ---------------------------------------------------------------------------

/// `FULL_PACKET` with `pm2_5_mass` set to `value` (to make a rule fire).
pub fn full_packet_with_pm25(value: f64) -> Vec<u8> {
    let text = std::str::from_utf8(FULL_PACKET).expect("fixture is UTF-8");
    let needle = "\"name\":\"pm2_5_mass\"";
    let at = text.find(needle).expect("pm2_5_mass in fixture");
    let value_at = at + text[at..].find("\"asDouble\":2.34").expect("pm2.5 value");
    let mut out = String::with_capacity(text.len() + 8);
    out.push_str(&text[..value_at]);
    out.push_str(&format!("\"asDouble\":{value}"));
    out.push_str(&text[value_at + "\"asDouble\":2.34".len()..]);
    out.into_bytes()
}

/// `FULL_PACKET` padded with spaces to exactly `MAX_BODY_BYTES`.
pub fn padded_full_packet() -> Vec<u8> {
    let mut body = FULL_PACKET.to_vec();
    body.resize(MAX_BODY_BYTES, b' ');
    body
}

const PACKET_HEAD: &str = "{\"resourceMetrics\":[{\"resource\":{\"attributes\":[\
     {\"key\":\"service.version\",\"value\":{\"stringValue\":\"1.0.0\"}}]},\
     \"scopeMetrics\":[{\"metrics\":[";
const PACKET_TAIL: &str = "]}]}]}";

/// Joins items into one packet, as many as fit into `MAX_BODY_BYTES`.
fn packet_of(items: impl Iterator<Item = String>) -> (Vec<u8>, usize) {
    let mut body = String::from(PACKET_HEAD);
    let mut count = 0;
    for item in items {
        let extra = item.len() + usize::from(count > 0);
        if body.len() + extra + PACKET_TAIL.len() > MAX_BODY_BYTES {
            break;
        }
        if count > 0 {
            body.push(',');
        }
        body.push_str(&item);
        count += 1;
    }
    body.push_str(PACKET_TAIL);
    (body.into_bytes(), count)
}

fn datapoint(device: &str, value: &str) -> String {
    format!(
        "{{\"attributes\":[{{\"key\":\"location\",\"value\":{{\"stringValue\":\"room\"}}}},\
         {{\"key\":\"device_id\",\"value\":{{\"stringValue\":\"{device}\"}}}}],\
         \"asDouble\":{value},\"timeUnixNano\":\"{FULL_PACKET_TS}000000000\"}}"
    )
}

/// Worst case for `samples.extra`: as many distinct unknown metric names as
/// fit into `MAX_BODY_BYTES`, each with one datapoint. Returns the body and
/// the metric count.
pub fn max_unknown_metrics() -> (Vec<u8>, usize) {
    packet_of((0..).map(|i| {
        format!(
            "{{\"name\":\"unknown_metric_{i:05}\",\"gauge\":{{\"dataPoints\":[{}]}}}}",
            datapoint("test-device", "12.5")
        )
    }))
}

/// One metric with as many datapoints as fit into `MAX_BODY_BYTES`, values as
/// decimal strings: the first datapoint counts, every later one names another
/// device and is skipped after its value and attributes are read.
pub fn max_datapoints() -> (Vec<u8>, usize) {
    let first = datapoint("test-device", "\"12.5\"");
    let rest = std::iter::repeat_with(|| datapoint("other-device", "\"13.5\""));
    let points: Vec<String> = std::iter::once(first).chain(rest.take(2000)).collect();
    // Fit the datapoint list inside one metric.
    let head = "{\"name\":\"pm2_5_mass\",\"gauge\":{\"dataPoints\":[";
    let tail = "]}}";
    let budget = MAX_BODY_BYTES - PACKET_HEAD.len() - PACKET_TAIL.len() - head.len() - tail.len();
    let mut list = String::new();
    let mut count = 0;
    for point in points {
        let extra = point.len() + usize::from(count > 0);
        if list.len() + extra > budget {
            break;
        }
        if count > 0 {
            list.push(',');
        }
        list.push_str(&point);
        count += 1;
    }
    let body = format!("{PACKET_HEAD}{head}{list}{tail}{PACKET_TAIL}");
    (body.into_bytes(), count)
}

/// `max_unknown_metrics` without its last byte: the parser reads almost all
/// of it and then fails (400).
pub fn truncated_max_packet() -> Vec<u8> {
    let (mut body, _) = max_unknown_metrics();
    body.pop();
    body
}

/// Nested arrays far beyond serde_json's recursion limit (400).
pub fn deep_nesting() -> Vec<u8> {
    let depth = MAX_BODY_BYTES / 2;
    let mut body = Vec::with_capacity(MAX_BODY_BYTES);
    body.extend(std::iter::repeat_n(b'[', depth));
    body.extend(std::iter::repeat_n(b']', depth));
    body
}

// ---------------------------------------------------------------------------
// Rules and states
// ---------------------------------------------------------------------------

/// A title of `RULE_TITLE_MAX_CHARS` characters of 4 bytes each, the longest
/// the rules API accepts.
pub fn longest_title() -> String {
    "😷".repeat(RULE_TITLE_MAX_CHARS)
}

pub fn threshold(id: i64, metric: &str, op: Op, fire_at: f64, hold_s: i64, title: &str) -> Rule {
    Rule {
        id,
        device_id: None,
        kind: RuleKind::Threshold,
        metric: Some(metric.to_owned()),
        op: Some(op),
        fire_at: Some(fire_at),
        clear_at: None,
        hold_s,
        title: title.to_owned(),
        priority: Priority::High,
        enabled: true,
        updated_at: 1,
    }
}

pub fn offline(id: i64, hold_s: i64, title: &str) -> Rule {
    Rule {
        kind: RuleKind::Offline,
        metric: None,
        op: None,
        fire_at: None,
        priority: Priority::Normal,
        ..threshold(id, "unused", Op::Gt, 0.0, hold_s, title)
    }
}

pub fn missing(id: i64, metric: &str, hold_s: i64, title: &str) -> Rule {
    Rule {
        kind: RuleKind::Missing,
        op: None,
        fire_at: None,
        priority: Priority::Normal,
        ..threshold(id, metric, Op::Gt, 0.0, hold_s, title)
    }
}

/// A realistic set for one home sensor: three threshold rules, one offline,
/// one missing. On `FULL_PACKET` none of them changes state.
pub fn realistic_rules() -> Vec<Rule> {
    vec![
        threshold(1, "pm2_5_mass", Op::Gt, 25.0, 0, "PM2.5 высокий"),
        threshold(2, "pm10_mass", Op::Gt, 50.0, 300, "PM10 высокий"),
        threshold(3, "temperature_celsius", Op::Lt, 16.0, 600, "Холодно"),
        offline(4, 600, "Датчик молчит"),
        missing(5, "pm2_5_mass", 600, "Нет PM2.5"),
    ]
}

/// `n` threshold rules that all fire on `FULL_PACKET` (each a `gt` just below
/// its metric's value), longest titles, `hold_s` 60, cycling over the 17
/// metrics.
pub fn firing_threshold_rules(n: usize) -> Vec<Rule> {
    let title = longest_title();
    (0..n)
        .map(|i| {
            let (metric, value) = FULL_PACKET_VALUES[i % FULL_PACKET_VALUES.len()];
            threshold(i as i64 + 1, metric, Op::Gt, value - 1.0, 60, &title)
        })
        .collect()
}

/// A `pending` state for every rule, old enough that each one fires now:
/// every rule must find its row (the lookup is part of the cost).
pub fn pending_states(rules: &[Rule], device_id: i64) -> Vec<aqm_worker::db::KeyedState> {
    rules
        .iter()
        .map(|rule| aqm_worker::db::KeyedState {
            rule_id: rule.id,
            device_id,
            state: RuleState {
                state: AlertState::Pending,
                since: FULL_PACKET_TS - 1_000,
                value: Some(99.0),
                fired_at: None,
            },
        })
        .collect()
}

/// The `alert_rules` rows of `rules` as D1 returns them (`db::RULE_COLUMNS`).
pub fn rule_rows(rules: &[Rule]) -> Vec<Value> {
    rules
        .iter()
        .map(|r| {
            json!({
                "id": r.id,
                "device_id": r.device_id,
                "kind": r.kind.as_str(),
                "metric": r.metric,
                "op": r.op.map(|op| op.as_str()),
                "fire_at": r.fire_at,
                "clear_at": r.clear_at,
                "hold_s": r.hold_s,
                "title": r.title,
                "priority": r.priority.as_str(),
                "enabled": i64::from(r.enabled),
                "updated_at": r.updated_at,
            })
        })
        .collect()
}

/// `alert_state` rows as D1 returns them (`db::STATE_COLUMNS`).
pub fn state_rows(states: &[aqm_worker::db::KeyedState]) -> Vec<Value> {
    states
        .iter()
        .map(|s| {
            json!({
                "rule_id": s.rule_id,
                "device_id": s.device_id,
                "state": s.state.state.as_str(),
                "since": s.state.since,
                "value": s.state.value,
                "fired_at": s.state.fired_at,
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Read side
// ---------------------------------------------------------------------------

/// The newest `samples` row of `GET /v1/latest` as JSON text (all 17 metrics
/// and one unknown metric in `extra`).
pub fn latest_sample_row() -> String {
    let mut row = serde_json::Map::new();
    row.insert("ts".into(), json!(FULL_PACKET_TS));
    for (name, value) in FULL_PACKET_VALUES {
        row.insert(name.into(), json!(value));
    }
    row.insert("extra".into(), json!("{\"co2_ppm\":612.0}"));
    Value::Object(row).to_string()
}

/// `n` active-alert rows (`ActiveAlertJson`) with the longest titles.
pub fn active_alert_rows(n: usize) -> Vec<Value> {
    let title = longest_title();
    (0..n)
        .map(|i| {
            json!({
                "rule_id": i + 1,
                "title": title,
                "state": if i % 2 == 0 { "firing" } else { "clearing" },
                "since": FULL_PACKET_TS - 60 * i as i64,
                "value": 31.5,
            })
        })
        .collect()
}

/// `n` event rows (`EventJson`) of `GET /v1/alerts`, by id descending (as the
/// SQL returns them), with full-length titles and realistic messages.
pub fn event_rows(n: usize) -> Vec<Value> {
    let title = longest_title();
    (0..n)
        .map(|i| {
            let id = 10_000 - i as i64;
            json!({
                "id": id,
                "rule_id": 1 + (i % 5),
                "device": "test-device",
                // Not in id order: the route sorts by time.
                "ts": FULL_PACKET_TS - 50 * ((i * 7) % n) as i64,
                "kind": if i % 2 == 0 { "fired" } else { "resolved" },
                "value": 31.5,
                "title": title,
                "message": "PM2.5 31,5 µg/m³ (порог 25 µg/m³), держится 5 минут",
                "priority": "high",
                "sent_at": FULL_PACKET_TS,
                "attempts": 1,
                "send_error": Value::Null,
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Cron
// ---------------------------------------------------------------------------

/// `devices` row as the cron run reads it (`cron::DeviceRow` is private).
#[derive(Clone, Debug)]
pub struct CronDevice {
    pub id: i64,
    pub last_seen: i64,
    pub last_ts: i64,
}

/// What [`cron_evaluation`] returns: `(rule id, device id, step)` of the steps
/// that change something, and the `missing` lookups as `(metric column, from)`.
pub type CronOutcome = (Vec<(i64, i64, Step)>, Vec<(&'static str, i64)>);

/// The pure part of one cron evaluation, in the order `cron::evaluate` and
/// `cron::missing_lookups` run it (crates/worker/src/cron.rs): pairs of rule ×
/// device that apply, the lookup bounds of the `missing` pairs (the D1
/// lookups themselves are replaced by `metric_ts`), then the steps that change
/// something.
pub fn cron_evaluation(
    rules: &[Rule],
    devices: &[CronDevice],
    states: &HashMap<(i64, i64), RuleState>,
    metric_ts: Option<i64>,
    now: i64,
) -> CronOutcome {
    let pairs: Vec<(&Rule, &CronDevice, Option<&RuleState>)> = devices
        .iter()
        .flat_map(|device| {
            rules
                .iter()
                .filter(move |rule| aqm_alerts::applies(rule, device.id))
                .map(move |rule| (rule, device, states.get(&(rule.id, device.id))))
        })
        .collect();

    let mut lookups = Vec::new();
    let mut found: HashMap<usize, Option<i64>> = HashMap::new();
    for (i, (rule, device, prev)) in pairs.iter().enumerate() {
        if rule.kind != RuleKind::Missing || !cron::is_online(device.last_seen, now) {
            continue;
        }
        let Some(column) = cron::metric_column(rule) else {
            continue;
        };
        lookups.push((column, cron::lookup_from(rule, *prev, device.last_ts)));
        found.insert(i, metric_ts);
    }

    let transitions = pairs
        .iter()
        .enumerate()
        .filter_map(|(i, (rule, device, prev))| {
            let step = match rule.kind {
                RuleKind::Offline => aqm_alerts::step_offline(rule, *prev, device.last_seen, now),
                RuleKind::Missing => aqm_alerts::step_missing(
                    rule,
                    *prev,
                    device.last_seen - 86_400,
                    device.last_seen,
                    device.last_ts,
                    *found.get(&i)?,
                    now,
                ),
                RuleKind::Threshold => return None,
            };
            (step.state.is_some() || step.event.is_some()).then_some((rule.id, device.id, step))
        })
        .collect();
    (transitions, lookups)
}

/// Scheduled rules (offline and missing) for the cron benchmarks: `n` rules,
/// half offline and half missing over the 17 metrics, longest titles.
pub fn scheduled_rules(n: usize) -> Vec<Rule> {
    let title = longest_title();
    (0..n)
        .map(|i| {
            let id = i as i64 + 1;
            if i % 2 == 0 {
                offline(id, 600, &title)
            } else {
                missing(id, METRICS[i % METRICS.len()], 600, &title)
            }
        })
        .collect()
}

/// `n` devices; `silent` ones last sent 2 h ago, the others 30 s ago.
pub fn cron_devices(n: usize, silent: bool, now: i64) -> Vec<CronDevice> {
    (0..n)
        .map(|i| {
            let last_seen = if silent { now - 7_200 } else { now - 30 };
            CronDevice {
                id: i as i64 + 1,
                last_seen,
                last_ts: last_seen,
            }
        })
        .collect()
}
