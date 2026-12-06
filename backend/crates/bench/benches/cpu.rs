//! CPU per invocation of the pure paths, native (a proxy for the Worker's
//! wasm32 CPU time; see the crate docs). One line per benchmark: median per
//! call, fastest sample, spread (MAD) and the median as a share of the Workers
//! Free 10 ms CPU limit.
//!
//!   sh tools/dev-shell.sh npm run bench
//!   sh tools/dev-shell.sh cargo bench -p aqm-bench --bench cpu -- [--filter <text>] [--json <path>] [--quick]
//!
//! What runs natively and what does not: the parser, the rule engine, the
//! conversion of D1 rows (as JSON values) into the model types, the bind texts
//! and the answer JSON. Not covered: `JsValue` creation for D1 binds and
//! `Response` building (wasm-bindgen imports abort off wasm32), and the
//! `serde_wasm_bindgen` walk over JS row objects (approximated here by serde
//! over `serde_json::Value`).

use std::collections::HashMap;

use aqm_bench::fixtures::{self as fx, CronDevice};
use aqm_bench::{Options, Runner};
use aqm_model::{
    AlertState, AlertsResponse, Batch, DeviceJson, EventJson, LatestResponse, NewEvent, Rule,
    RuleState, METRICS,
};
use aqm_worker::auth::{allows, Access};
use aqm_worker::cron::{self, Outgoing};
use aqm_worker::db::{EventRow, KeyedState, RuleRow, StateRow};
use aqm_worker::ingest::{evaluate, redact};
use aqm_worker::read;
use serde::Deserialize;
use serde_json::{Map, Value};

fn main() {
    let options = match Options::from_args(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(err) => {
            eprintln!("cpu bench: {err}");
            std::process::exit(2);
        }
    };
    let mut r = Runner::new(options);
    otlp(&mut r);
    rules(&mut r);
    ingest(&mut r);
    auth(&mut r);
    reads(&mut r);
    crons(&mut r);
    if let Err(err) = r.finish() {
        eprintln!("cpu bench: {err}");
        std::process::exit(1);
    }
}

// ---------------------------------------------------------------------------
// Packet parsing (`aqm_otlp::parse`), every body at most MAX_BODY_BYTES
// ---------------------------------------------------------------------------

fn otlp(r: &mut Runner) {
    let ok = |body: &[u8], now: i64| aqm_otlp::parse(body, now).expect("packet parses");

    let full = fx::FULL_PACKET;
    assert_eq!(ok(full, fx::NOW).values.iter().flatten().count(), 17);
    r.bench("otlp/parse/full_packet", "5.1 KB, 17 metrics", || {
        ok(full, fx::NOW)
    });

    let golden = fx::GOLDEN_PACKET;
    assert_eq!(
        ok(golden, fx::GOLDEN_PACKET_TS)
            .values
            .iter()
            .flatten()
            .count(),
        11
    );
    r.bench(
        "otlp/parse/golden",
        "firmware golden packet, 3.4 KB",
        || ok(golden, fx::GOLDEN_PACKET_TS),
    );

    let padded = fx::padded_full_packet();
    r.bench(
        "otlp/parse/padded_64k",
        "full packet + spaces to 64 KiB",
        || ok(&padded, fx::NOW),
    );

    let (unknown, n) = fx::max_unknown_metrics();
    assert_eq!(ok(&unknown, fx::NOW).extra.len(), n);
    r.bench(
        "otlp/parse/max_unknown_metrics",
        &format!("64 KiB, {n} distinct unknown metrics, + extra_json"),
        || {
            let batch = ok(&unknown, fx::NOW);
            aqm_otlp::extra_json(&batch)
        },
    );

    let (points, n) = fx::max_datapoints();
    assert_eq!(ok(&points, fx::NOW).values.iter().flatten().count(), 1);
    r.bench(
        "otlp/parse/max_datapoints",
        &format!("64 KiB, one metric, {n} datapoints, string values, other device"),
        || ok(&points, fx::NOW),
    );

    // The 400 path as the handler runs it: parse error, then `redact` for the log.
    let reject = |body: &[u8]| {
        let err = aqm_otlp::parse(body, fx::NOW).expect_err("refused");
        redact(&err.to_string())
    };
    let truncated = fx::truncated_max_packet();
    r.bench(
        "otlp/reject/truncated_64k",
        "64 KiB packet cut by one byte: parsed to the end, 400 + redact",
        || reject(&truncated),
    );
    let deep = fx::deep_nesting();
    r.bench(
        "otlp/reject/deep_nesting_64k",
        "64 KiB of [[[...]]]: recursion limit, 400 + redact",
        || reject(&deep),
    );
}

// ---------------------------------------------------------------------------
// Rule evaluation on one packet (`ingest::evaluate`)
// ---------------------------------------------------------------------------

fn rules(r: &mut Runner) {
    let batch = aqm_otlp::parse(fx::FULL_PACKET, fx::NOW).expect("parses");

    let realistic = fx::realistic_rules();
    let quiet_states: Vec<KeyedState> = Vec::new();
    assert!(evaluate(
        &realistic,
        &quiet_states,
        fx::DEVICE_ID,
        &batch,
        Some(0),
        fx::NOW
    )
    .is_empty());
    r.bench(
        "rules/evaluate/realistic_quiet",
        "5 rules (3 threshold, offline, missing), nothing changes",
        || {
            evaluate(
                &realistic,
                &quiet_states,
                fx::DEVICE_ID,
                &batch,
                Some(0),
                fx::NOW,
            )
        },
    );

    let firing = aqm_otlp::parse(&fx::full_packet_with_pm25(31.5), fx::NOW).expect("parses");
    let fired = evaluate(
        &realistic,
        &quiet_states,
        fx::DEVICE_ID,
        &firing,
        Some(0),
        fx::NOW,
    );
    assert_eq!(fired.iter().filter(|(_, s)| s.event.is_some()).count(), 1);
    r.bench(
        "rules/evaluate/realistic_fires",
        "5 rules, PM2.5 rule fires (event text built)",
        || {
            evaluate(
                &realistic,
                &quiet_states,
                fx::DEVICE_ID,
                &firing,
                Some(0),
                fx::NOW,
            )
        },
    );

    // No cap on the number of rules exists in the API; the sweep shows how the
    // cost grows. Every rule has a `pending` row (found by a linear search in
    // `evaluate`) and fires, with the longest title.
    for n in [17, 100, 1000] {
        let rules = fx::firing_threshold_rules(n);
        let states = fx::pending_states(&rules, fx::DEVICE_ID);
        let steps = evaluate(&rules, &states, fx::DEVICE_ID, &batch, Some(0), fx::NOW);
        assert_eq!(steps.iter().filter(|(_, s)| s.event.is_some()).count(), n);
        r.bench(
            &format!("rules/evaluate/all_fire_{n}"),
            &format!("{n} threshold rules, all fire, 242-char titles"),
            || evaluate(&rules, &states, fx::DEVICE_ID, &batch, Some(0), fx::NOW),
        );
    }
}

// ---------------------------------------------------------------------------
// The pure part of one ingest request, in handler order
// ---------------------------------------------------------------------------

/// `handle` + `store` without D1 and JS: parse; read rows into rules and
/// states (`db::rules` / `db::states`); `evaluate`; the values `write_statements`
/// binds (`extra_json` and every text); and, after the answer, the Pushover
/// body of each new event. Returns the bytes of text bound and sent.
fn ingest_pure(body: &[u8], rule_rows: &[Value], state_rows: &[Value], last_ts: i64) -> usize {
    let batch: Batch = aqm_otlp::parse(body, fx::NOW).expect("parses");
    let rules: Vec<Rule> = rule_rows
        .iter()
        .map(|v| {
            RuleRow::deserialize(v)
                .expect("row")
                .into_rule()
                .expect("rule")
        })
        .collect();
    let states: Vec<KeyedState> = state_rows
        .iter()
        .map(|v| {
            StateRow::deserialize(v)
                .expect("row")
                .into_state()
                .expect("state")
        })
        .collect();
    let steps = evaluate(
        &rules,
        &states,
        fx::DEVICE_ID,
        &batch,
        Some(last_ts),
        fx::NOW,
    );

    let mut bytes = batch.device_key.len();
    bytes += aqm_otlp::extra_json(&batch).map_or(0, |e| e.len());
    bytes += batch.location.as_deref().map_or(0, str::len);
    bytes += batch.firmware.as_deref().map_or(0, str::len);
    for (_, step) in &steps {
        if let Some(state) = &step.state {
            bytes += state.state.as_str().len();
        }
        if let Some(event) = &step.event {
            bytes += event.kind.as_str().len() + event.title.len() + event.message.len();
            bytes += event.priority.as_str().len();
            bytes += pushover_body(event).len();
        }
    }
    bytes
}

/// What `notify::deliver` builds before the fetch: the message, then the
/// JSON body (`pushover::send`, dummy keys).
fn pushover_body(event: &NewEvent) -> String {
    let message = aqm_alerts::pushover_message(event);
    let mut body = serde_json::to_value(&message).expect("serializes");
    body["token"] = Value::from("t".repeat(30));
    body["user"] = Value::from("u".repeat(30));
    body.to_string()
}

fn ingest(r: &mut Runner) {
    let realistic = fx::realistic_rules();
    let rows = fx::rule_rows(&realistic);
    let no_states: Vec<Value> = Vec::new();

    r.bench(
        "ingest/pure/quiet_packet",
        "parse + 5 rule rows + evaluate + binds; nothing fires",
        || ingest_pure(fx::FULL_PACKET, &rows, &no_states, 0),
    );

    let firing = fx::full_packet_with_pm25(31.5);
    r.bench(
        "ingest/pure/packet_fires_rule",
        "as above; PM2.5 rule fires, + Pushover body",
        || ingest_pure(&firing, &rows, &no_states, 0),
    );

    let late = fx::FULL_PACKET_TS + 50;
    r.bench(
        "ingest/pure/late_packet",
        "older than the newest sample: threshold rules skipped",
        || ingest_pure(fx::FULL_PACKET, &rows, &no_states, late),
    );

    let (unknown, n) = fx::max_unknown_metrics();
    r.bench(
        "ingest/pure/max_unknown_metrics",
        &format!("64 KiB packet with {n} unknown metrics, 5 rules"),
        || ingest_pure(&unknown, &rows, &no_states, 0),
    );

    for n in [100, 1000] {
        let rules = fx::firing_threshold_rules(n);
        let rule_rows = fx::rule_rows(&rules);
        let state_rows = fx::state_rows(&fx::pending_states(&rules, fx::DEVICE_ID));
        r.bench(
            &format!("ingest/pure/all_fire_{n}"),
            &format!("{n} rules with rows, all fire, + {n} Pushover bodies"),
            || ingest_pure(fx::FULL_PACKET, &rule_rows, &state_rows, 0),
        );
    }
}

// ---------------------------------------------------------------------------
// Auth (`auth::allows`; SHA-256 + constant-time comparison, kept as is)
// ---------------------------------------------------------------------------

fn auth(r: &mut Runner) {
    let password = "p".repeat(32);
    let read_token = "r".repeat(32);
    let admin_token = "a".repeat(32);
    let secret = |name: &str| -> Option<String> {
        match name {
            aqm_worker::auth::INGEST_PASSWORD => Some(password.clone()),
            aqm_worker::auth::READ_TOKEN => Some(read_token.clone()),
            aqm_worker::auth::ADMIN_TOKEN => Some(admin_token.clone()),
            _ => None,
        }
    };
    let basic = format!(
        "Basic {}",
        base64_encode(format!("device:{password}").as_bytes())
    );
    let read = format!("Bearer {read_token}");
    let admin = format!("Bearer {admin_token}");
    assert!(allows(Access::Device, Some(&basic), secret));
    assert!(allows(Access::Read, Some(&read), secret));
    assert!(!allows(Access::Admin, Some(&read), secret));

    r.bench("auth/device_basic", "base64 + 2 × SHA-256", || {
        allows(Access::Device, Some(&basic), secret)
    });
    r.bench(
        "auth/read_bearer",
        "4 × SHA-256 (read and admin both checked)",
        || allows(Access::Read, Some(&read), secret),
    );
    r.bench("auth/admin_bearer", "2 × SHA-256", || {
        allows(Access::Admin, Some(&admin), secret)
    });
    r.bench("auth/wrong_admin_token", "2 × SHA-256, refused", || {
        allows(Access::Admin, Some(&read), secret)
    });
}

/// Standard base64 with padding (test input only; the Worker decodes with
/// the `base64` crate).
fn base64_encode(input: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Read routes: rows → answer JSON
// ---------------------------------------------------------------------------

fn reads(r: &mut Runner) {
    // GET /v1/latest: the sample row (JSON text here; a JS object in the
    // Worker), its values and `extra`, two active alerts, the answer.
    let sample = fx::latest_sample_row();
    let alerts = fx::active_alert_rows(2);
    let latest = || {
        let row: Map<String, Value> = serde_json::from_str(&sample).expect("row");
        let ts = row.get("ts").and_then(Value::as_i64).expect("ts");
        let mut values = read::sample_values(&row);
        if let Some(Value::String(extra)) = row.get("extra") {
            read::merge_extra(&mut values, extra).expect("extra");
        }
        let body = LatestResponse {
            device: DeviceJson {
                id: "test-device".into(),
                location: Some("test_room".into()),
                firmware: Some("1.0.0".into()),
                last_seen: fx::NOW,
                online: read::is_online(fx::NOW, fx::NOW),
            },
            ts,
            age_s: read::age_s(ts, fx::NOW),
            values,
            alerts: alerts
                .iter()
                .map(|v| Deserialize::deserialize(v).expect("alert"))
                .collect(),
        };
        serde_json::to_string(&body).expect("serializes")
    };
    assert!(latest().contains("co2_ppm"));
    r.bench(
        "read/latest",
        "17 metrics + extra, 2 active alerts → JSON",
        latest,
    );

    // GET /v1/alerts: 50 events (EVENTS_PAGE) and 5 active alerts.
    let events = fx::event_rows(aqm_model::EVENTS_PAGE);
    let active = fx::active_alert_rows(5);
    let alerts_route = || {
        let mut events: Vec<EventJson> = events
            .iter()
            .map(|v| EventJson::deserialize(v).expect("event"))
            .collect();
        read::sort_events(&mut events);
        let body = AlertsResponse {
            active: active
                .iter()
                .map(|v| Deserialize::deserialize(v).expect("alert"))
                .collect(),
            events,
        };
        serde_json::to_string(&body).expect("serializes")
    };
    assert!(alerts_route().len() > 50 * 900);
    r.bench(
        "read/alerts",
        "50 events with 242-char titles + 5 active → JSON",
        alerts_route,
    );
}

// ---------------------------------------------------------------------------
// Cron: rules × devices, then the send queue
// ---------------------------------------------------------------------------

fn crons(r: &mut Runner) {
    let now = fx::NOW;
    let states_of = |rows: &[Value]| -> HashMap<(i64, i64), RuleState> {
        rows.iter()
            .map(|v| {
                StateRow::deserialize(v)
                    .expect("row")
                    .into_state()
                    .expect("state")
            })
            .map(|k| ((k.rule_id, k.device_id), k.state))
            .collect()
    };
    let rules_of = |rows: &[Value]| -> Vec<Rule> {
        rows.iter()
            .map(|v| {
                RuleRow::deserialize(v)
                    .expect("row")
                    .into_rule()
                    .expect("rule")
            })
            .collect()
    };

    // Realistic: one device on line, the offline and missing rule of the
    // realistic set, no states, the metric present: nothing changes.
    let realistic: Vec<Rule> = fx::realistic_rules()
        .into_iter()
        .filter(|rule| rule.kind != aqm_model::RuleKind::Threshold)
        .collect();
    let rows = fx::rule_rows(&realistic);
    let device = fx::cron_devices(1, false, now);
    let no_states: Vec<Value> = Vec::new();
    let quiet = |rows: &[Value], devices: &[CronDevice], states: &[Value], metric_ts| {
        let rules = rules_of(rows);
        let states = states_of(states);
        let (transitions, lookups) = fx::cron_evaluation(&rules, devices, &states, metric_ts, now);
        transitions.len() + lookups.len()
    };
    assert_eq!(quiet(&rows, &device, &no_states, Some(now - 30)), 1);
    r.bench(
        "cron/evaluate/realistic_quiet",
        "1 device, offline + missing rule, nothing changes",
        || quiet(&rows, &device, &no_states, Some(now - 30)),
    );

    // Worst cases: every pair fires. Silent devices fire the offline rules;
    // devices on line with the metric gone fire the missing rules.
    for (n_rules, n_devices) in [(10, 1), (100, 1), (100, 10)] {
        let rules = fx::scheduled_rules(n_rules);
        let rows = fx::rule_rows(&rules);
        let silent = fx::cron_devices(n_devices, true, now);
        let fired = quiet(&rows, &silent, &no_states, None);
        assert_eq!(fired, n_devices * n_rules / 2);
        r.bench(
            &format!("cron/evaluate/offline_fire_{n_rules}x{n_devices}"),
            &format!("{n_rules} rules × {n_devices} silent devices, offline rules fire"),
            || quiet(&rows, &silent, &no_states, None),
        );
        let online = fx::cron_devices(n_devices, false, now);
        r.bench(
            &format!("cron/evaluate/missing_fire_{n_rules}x{n_devices}"),
            &format!("{n_rules} rules × {n_devices} devices on line, missing rules fire"),
            || quiet(&rows, &online, &no_states, None),
        );
    }

    // Send queue: 10 retries read from D1 (event rows) + new events.
    let event_rows: Vec<Value> = fx::event_rows(cron::MAX_SENDS_PER_RUN)
        .into_iter()
        .map(|mut v| {
            v["kind"] = Value::from("fired");
            v
        })
        .collect();
    let fresh: Vec<Outgoing> = (0..20)
        .map(|i| Outgoing {
            id: 20_000 + i,
            attempts: 0,
            event: EventRow::deserialize(&event_rows[0])
                .expect("row")
                .into_event()
                .expect("event")
                .event,
        })
        .collect();
    let queue = || {
        let retries: Vec<Outgoing> = event_rows
            .iter()
            .map(|v| {
                let stored = EventRow::deserialize(v)
                    .expect("row")
                    .into_event()
                    .expect("event");
                Outgoing {
                    id: stored.id,
                    attempts: 1,
                    event: stored.event,
                }
            })
            .collect();
        let queue = cron::send_queue(retries, fresh.clone(), cron::MAX_SENDS_PER_RUN);
        queue
            .iter()
            .map(|item| pushover_body(&item.event).len())
            .sum::<usize>()
    };
    assert!(queue() > 0);
    r.bench(
        "cron/send_queue",
        "10 retry rows + 20 new events → 10 queued, + 10 Pushover bodies",
        queue,
    );

    // Unused-import guard for the names the cron loop needs.
    let _ = (AlertState::Ok, METRICS.len());
}
