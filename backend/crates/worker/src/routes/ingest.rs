//! `POST /otlp/v1/metrics`: one OTLP JSON packet from the sensor
//! (design: "Приём данных"). Device auth is already checked by the router.
//!
//! | Case                                            | Answer                    |
//! |-------------------------------------------------|---------------------------|
//! | packet stored                                   | 200 `{}`                  |
//! | same device and sample time again (dropped)     | 200 `{}`                  |
//! | body over `MAX_BODY_BYTES`                      | 413                       |
//! | not an OTLP packet, or no usable value          | 400, the reason is logged |
//! | D1 failed or did not answer in [`DB_BUDGET_MS`] | 503                       |
//!
//! Database work, [`DB_BUDGET_MS`] in total (the firmware waits 5 s, and a 503
//! does not restart it while a missing answer does):
//! 1. one read batch: the device, the enabled rules that may apply to it, and
//!    its `alert_state` rows;
//! 2. only for a device's first packet: insert its `devices` row;
//! 3. one write batch, one transaction: the sample, the device row, the
//!    `alert_state` rows that changed and the new `alert_events`.
//!
//! A quiet packet writes 2 rows (the sample and the device). Notifications and
//! the optional Grafana forwarding run after the answer (`ctx.wait_until`).
//!
//! Choices the design leaves open:
//! - Every packet answered 200 is contact: `last_seen` moves and `offline`
//!   rules can resolve, for duplicates and older samples too. A 400 or 413
//!   writes nothing and is not contact.
//! - Threshold rules see a sample only if it is newer than every stored one
//!   (`ts > last_ts`): an older sample is stored but does not rewrite the
//!   present state, and a duplicate is never evaluated twice.
//! - `location` and `firmware` come from the packet; a packet without them
//!   keeps the stored values.
//! - If the rules or states cannot be read into the model types, the sample is
//!   still stored and the problem is logged: alerting never costs a sample.
//! - Grafana gets a packet only when its sample was newly stored.
//!
//! Limits of "nothing written" on a 503: a batch that timed out may still
//! commit afterwards (its events are then left to the schedule's retry), and a
//! first packet whose write batch fails leaves its `devices` row behind.

use std::fmt::Display;
use std::future::Future;
use std::pin::pin;
use std::time::Duration;

use aqm_model::{
    metric_index, Batch, NewEvent, Rule, RuleKind, SendOutcome, Step, MAX_BODY_BYTES, METRIC_COUNT,
};
use futures_util::future::{select, Either};
use futures_util::StreamExt;
use serde::Deserialize;
use worker::{console_error, console_warn, Context, Delay, Env, Request};

use crate::db::{self, D1Database, D1PreparedStatement, D1Result, IdRow, KeyedState};
use crate::error::{self, ApiError, ApiResult};
use crate::{forward, notify, Boxed};

/// All database work of one packet must finish within this many milliseconds.
pub const DB_BUDGET_MS: u64 = 3_000;

/// Most Pushover sends attempted inline in `ctx.wait_until` for a single packet.
/// Any excess stays in `alert_events` for the 5-minute schedule to deliver.
pub const MAX_SENDS_PER_INGEST: usize = 5;

/// Bounds on stored metadata and unknown metrics to prevent a compromised
/// device credential from bloating D1 or starving cron / `/v1/latest`.
pub const MAX_DEVICES: i64 = 16;
pub const MAX_LABEL_BYTES: usize = 128;
pub const MAX_EXTRA_METRICS: usize = 32;
pub const MAX_EXTRA_JSON_BYTES: usize = 4 * 1024;

// ---------------------------------------------------------------------------
// SQL
// ---------------------------------------------------------------------------

/// Read batch, statement 1: the device.
pub const DEVICE_SQL: &str = "SELECT id, last_ts FROM devices WHERE device_key = ?1";

/// Read batch, statement 2: the enabled rules the packet checks (missing rules
/// are the schedule's) that are global or bound to this device. Selects
/// exactly `db::RULE_COLUMNS`.
pub const RULES_SQL: &str = "SELECT \
     id, device_id, kind, metric, op, fire_at, clear_at, hold_s, title, priority, enabled, updated_at \
     FROM alert_rules \
     WHERE enabled = 1 AND kind IN ('threshold', 'offline') \
       AND (device_id IS NULL OR device_id = (SELECT id FROM devices WHERE device_key = ?1))";

/// Read batch, statement 3: the device's alert states. Selects exactly
/// `db::STATE_COLUMNS`.
pub const STATES_SQL: &str = "SELECT rule_id, device_id, state, since, value, fired_at \
     FROM alert_state \
     WHERE device_id = (SELECT id FROM devices WHERE device_key = ?1)";

/// A device's first packet. A concurrent first packet of the same device
/// makes this an update, so the id comes back either way.
pub const NEW_DEVICE_SQL: &str = "INSERT INTO devices \
     (device_key, location, firmware, first_seen, last_seen, last_ts) \
     VALUES (?1, ?2, ?3, ?4, ?4, ?5) \
     ON CONFLICT (device_key) DO UPDATE SET last_seen = excluded.last_seen \
     RETURNING id";

/// Write batch: the sample. A sample that is already stored is dropped.
/// Columns: device_id, ts, the 17 metrics in `METRICS` order, extra.
pub const SAMPLE_SQL: &str = "INSERT INTO samples (device_id, ts, \
     temperature_celsius, humidity_percent, pm1_0_mass, pm2_5_mass, pm4_0_mass, pm10_mass, \
     pm0_5_count, pm1_0_count, pm2_5_count, pm4_0_count, pm10_count, typical_particle_size, \
     sps30_fan_cleaning_age, sps30_device_status, case_fan_speed, wifi_rssi, heap_free, extra) \
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20) \
     ON CONFLICT (device_id, ts) DO NOTHING";

/// Write batch: the device row. `last_seen` is server time; `last_ts` never
/// goes back.
pub const DEVICE_UPDATE_SQL: &str = "UPDATE devices SET \
     last_seen = ?2, last_ts = MAX(last_ts, ?3), \
     location = COALESCE(?4, location), firmware = COALESCE(?5, firmware) \
     WHERE id = ?1";

/// Write batch: insert a new `alert_state` row when no row existed on read
/// (CAS via `ON CONFLICT DO NOTHING`, and only if the rule is still enabled
/// with the same `updated_at`).
pub const STATE_SQL: &str = "INSERT INTO alert_state \
     (rule_id, device_id, state, since, value, fired_at) \
     SELECT ?1, ?2, ?3, ?4, ?5, ?6 \
     WHERE EXISTS (SELECT 1 FROM alert_rules WHERE id = ?1 AND enabled = 1 AND updated_at = ?7) \
     ON CONFLICT (rule_id, device_id) DO NOTHING";

/// Write batch: update an existing `alert_state` row only if it still holds
/// the `(state, since)` read earlier and the rule is still enabled with the
/// same `updated_at`.
pub const STATE_UPDATE_SQL: &str = "UPDATE alert_state \
     SET state = ?3, since = ?4, value = ?5, fired_at = ?6 \
     WHERE rule_id = ?1 AND device_id = ?2 AND state = ?7 AND since = ?8 \
       AND EXISTS (SELECT 1 FROM alert_rules WHERE id = ?1 AND enabled = 1 AND updated_at = ?9)";

/// Write batch: one new `alert_events` row when no `alert_state` row existed
/// on read, guarded by `NOT EXISTS` on `alert_state` and the rule's
/// `enabled = 1 AND updated_at = ?9`.
pub const EVENT_SQL: &str = "INSERT INTO alert_events \
     (rule_id, device_id, ts, kind, value, title, message, priority) \
     SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8 \
     WHERE NOT EXISTS (SELECT 1 FROM alert_state WHERE rule_id = ?1 AND device_id = ?2) \
       AND EXISTS (SELECT 1 FROM alert_rules WHERE id = ?1 AND enabled = 1 AND updated_at = ?9) \
     RETURNING id";

/// Write batch: one new `alert_events` row when an `alert_state` row existed
/// on read, guarded by CAS on `(state, since)` and the rule's
/// `enabled = 1 AND updated_at = ?11`.
pub const EVENT_UPDATE_SQL: &str = "INSERT INTO alert_events \
     (rule_id, device_id, ts, kind, value, title, message, priority) \
     SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8 \
     WHERE EXISTS (SELECT 1 FROM alert_state \
       WHERE rule_id = ?1 AND device_id = ?2 AND state = ?9 AND since = ?10) \
       AND EXISTS (SELECT 1 FROM alert_rules WHERE id = ?1 AND enabled = 1 AND updated_at = ?11) \
     RETURNING id";

// ---------------------------------------------------------------------------
// Handler
// ---------------------------------------------------------------------------

pub async fn handle(mut req: Request, env: Env, ctx: &Context) -> ApiResult {
    let body = read_body(&mut req).await?;
    let now = db::now_s();
    let batch = aqm_otlp::parse(&body, now).map_err(|err| {
        let reason = redact(&err.to_string());
        console_warn!("ingest: 400: {reason}");
        ApiError::bad_request(reason)
    })?;
    validate_batch(&batch)?;

    let stored = store(&env, &batch, now).await?;

    if stored.new_sample {
        if let Some(target) = forward::Target::from_env(&env) {
            ctx.wait_until(target.send(body));
        }
    }
    if !stored.events.is_empty() {
        ctx.wait_until(send_events(env.clone(), stored.events));
    }
    error::static_json(200, "{}")
}

/// The body, refused with 413 when `Content-Length` or the bytes actually sent
/// exceed `MAX_BODY_BYTES` (reading stops there). A request without a body
/// gives an empty one, which the parser refuses.
async fn read_body(req: &mut Request) -> Result<Vec<u8>, ApiError> {
    let headers = req.headers();
    let has_content_encoding = headers
        .get("Content-Encoding")
        .ok()
        .flatten()
        .is_some_and(|v| !v.trim().is_empty());
    let declared = (!has_content_encoding)
        .then(|| {
            headers
                .get("Content-Length")
                .ok()
                .flatten()
                .and_then(|value| value.trim().parse::<u64>().ok())
        })
        .flatten();
    if let Some(len) = declared {
        if len > MAX_BODY_BYTES as u64 {
            return Err(too_large());
        }
        // Fast path: the sensor always sends Content-Length, so read the body
        // in one JS `arrayBuffer()` call without compiling `wasm-streams`.
        let body = req
            .bytes()
            .await
            .map_err(|err| ApiError::bad_request(format!("cannot read the body: {err}")))?;
        if body.len() > MAX_BODY_BYTES {
            return Err(too_large());
        }
        return Ok(body);
    }
    // Boxed: requests without Content-Length (chunked) keep their own function.
    let stream: Boxed<'_, Result<Vec<u8>, ApiError>> = Box::pin(read_body_stream(req));
    stream.await
}

async fn read_body_stream(req: &mut Request) -> Result<Vec<u8>, ApiError> {
    let Ok(mut stream) = req.stream() else {
        return Ok(Vec::new());
    };
    let mut body: Vec<u8> = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk =
            chunk.map_err(|err| ApiError::bad_request(format!("cannot read the body: {err}")))?;
        if body.len() + chunk.len() > MAX_BODY_BYTES {
            return Err(too_large());
        }
        if body.is_empty() {
            body = chunk;
        } else {
            body.extend_from_slice(&chunk);
        }
    }
    Ok(body)
}

fn too_large() -> ApiError {
    console_warn!("ingest: 413: body larger than {MAX_BODY_BYTES} bytes");
    ApiError::payload_too_large()
}

/// Sends stored events sequentially after the answer, stopping on the first
/// Pushover failure or refusal (so invalid keys or rate limits do not hammer
/// Pushover) and capping at [`MAX_SENDS_PER_INGEST`] to stay well inside
/// Cloudflare's subrequest budget. Any remaining events are picked up by the
/// 5-minute schedule.
async fn send_events(env: Env, events: Vec<(i64, NewEvent)>) {
    let db = match db::database(&env) {
        Ok(db) => db,
        Err(err) => {
            console_error!("alert events: not sent: {err}");
            return;
        }
    };
    let mut tally = db::Tally::default();
    let mut sent = 0usize;
    for (id, event) in events {
        if sent >= MAX_SENDS_PER_INGEST {
            break;
        }
        match notify::deliver(
            &env,
            &db,
            id,
            notify::NEW_EVENT_ATTEMPTS,
            &event,
            &mut tally,
        )
        .await
        {
            Ok(notify::Delivery::Skipped) => {}
            Ok(notify::Delivery::Sent(SendOutcome::Accepted)) => sent += 1,
            Ok(notify::Delivery::Sent(
                SendOutcome::Refused { .. } | SendOutcome::Failed { .. },
            )) => break,
            Err(err) => {
                console_error!("alert event {id}: delivery stopped: {err}");
                break;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Database
// ---------------------------------------------------------------------------

/// What the write did: whether the sample row is new, and the inserted events.
struct Stored {
    new_sample: bool,
    events: Vec<(i64, NewEvent)>,
}

#[derive(Deserialize)]
struct DeviceRow {
    id: i64,
    last_ts: i64,
}

#[derive(Deserialize)]
struct CountRow {
    count: i64,
}

async fn store(env: &Env, batch: &Batch, now: i64) -> Result<Stored, ApiError> {
    let db = db::database(env)?;
    let deadline = db::now_ms() + DB_BUDGET_MS;

    let read = batch_within(&db, deadline, read_statements(&db, &batch.device_key)?).await?;
    let [device, rules, states] = <[D1Result; 3]>::try_from(read)
        .map_err(|_| unavailable("read batch: wrong result count"))?;
    let device = device
        .results::<DeviceRow>()
        .map_err(unavailable)?
        .into_iter()
        .next();
    let (rules, states) = match (db::rules(&rules), db::states(&states)) {
        (Ok(rules), Ok(states)) => (rules, states),
        (Err(err), _) | (_, Err(err)) => {
            console_error!("ingest: alert rules not checked: {err}");
            (Vec::new(), Vec::new())
        }
    };

    let (device_id, last_ts) = match device {
        Some(device) => (device.id, Some(device.last_ts)),
        None => {
            // Boxed: only runs once for a device's first-ever packet, so keep
            // it out of `ingest::handle`'s hot-path cold-start compilation.
            let insert: Boxed<'_, Result<i64, ApiError>> =
                Box::pin(insert_device(&db, batch, now, deadline));
            (insert.await?, None)
        }
    };

    let transitions = evaluate_transitions(&rules, &states, device_id, batch, last_ts, now);
    let write = write_statements(&db, device_id, batch, now, transitions)?;
    let results = batch_within(&db, deadline, write.statements).await?;

    // `changes` of the sample insert: 0 = the sample was already stored.
    let new_sample = results
        .first()
        .and_then(|result| result.meta().ok().flatten())
        .and_then(|meta| meta.changes)
        .is_none_or(|changes| changes > 0);
    let events = if write.events.is_empty() {
        Vec::new()
    } else {
        collect_events(&results, write.events)
    };
    Ok(Stored { new_sample, events })
}

#[inline(never)]
fn collect_events(results: &[D1Result], pending: Vec<(usize, NewEvent)>) -> Vec<(i64, NewEvent)> {
    let mut events = Vec::with_capacity(pending.len());
    for (index, event) in pending {
        match results.get(index).map(|result| result.results::<IdRow>()) {
            Some(Ok(rows)) => events.extend(rows.into_iter().next().map(|row| (row.id, event))),
            // The row is stored; the schedule's retry sends it.
            Some(Err(err)) => console_error!("ingest: id of a new alert event unknown: {err}"),
            None => console_error!("ingest: write batch: wrong result count"),
        }
    }
    events
}

#[inline(never)]
fn read_statements(
    db: &D1Database,
    device_key: &str,
) -> Result<Vec<D1PreparedStatement>, ApiError> {
    [DEVICE_SQL, RULES_SQL, STATES_SQL]
        .into_iter()
        .map(|sql| {
            db.prepare(sql)
                .bind(&[db::text(device_key)])
                .map_err(unavailable)
        })
        .collect()
}

/// Inserts the device of a first packet; its id. Refuses with 400 once
/// [`MAX_DEVICES`] devices are already registered.
async fn insert_device(
    db: &D1Database,
    batch: &Batch,
    now: i64,
    deadline_ms: u64,
) -> Result<i64, ApiError> {
    let count_res = within(
        deadline_ms,
        db.prepare("SELECT COUNT(*) AS count FROM devices").all(),
    )
    .await?;
    let existing = count_res
        .results::<CountRow>()
        .map_err(unavailable)?
        .into_iter()
        .next()
        .map(|row| row.count)
        .unwrap_or(0);
    if existing >= MAX_DEVICES {
        console_warn!("ingest: 400: device limit ({MAX_DEVICES}) reached");
        return Err(ApiError::bad_request(format!(
            "device limit reached (max {MAX_DEVICES})"
        )));
    }
    let result = within(
        deadline_ms,
        db.prepare(NEW_DEVICE_SQL)
            .bind(&[
                db::text(&batch.device_key),
                db::opt_text(batch.location.as_deref()),
                db::opt_text(batch.firmware.as_deref()),
                db::int(now),
                db::int(batch.ts),
            ])
            .map_err(unavailable)?
            .all(),
    )
    .await?;
    result
        .results::<IdRow>()
        .map_err(unavailable)?
        .into_iter()
        .next()
        .map(|row| row.id)
        .ok_or_else(|| unavailable("new device: no id returned"))
}

/// The write batch, and for each new event the index of its statement.
struct WriteBatch {
    statements: Vec<D1PreparedStatement>,
    events: Vec<(usize, NewEvent)>,
}

/// A transition produced by `evaluate_transitions`, carrying the previous state
/// and rule version needed for compare-and-swap writes.
struct Transition {
    rule_id: i64,
    rule_updated_at: i64,
    prev: Option<aqm_model::RuleState>,
    step: Step,
}

#[inline(never)]
fn write_statements(
    db: &D1Database,
    device_id: i64,
    batch: &Batch,
    now: i64,
    transitions: Vec<Transition>,
) -> Result<WriteBatch, ApiError> {
    let mut statements = Vec::with_capacity(2 + 2 * transitions.len());
    let mut events = Vec::new();

    let mut sample = Vec::with_capacity(METRIC_COUNT + 3);
    sample.push(db::int(device_id));
    sample.push(db::int(batch.ts));
    sample.extend(batch.values.iter().map(|value| db::opt_real(*value)));
    sample.push(db::opt_text(aqm_otlp::extra_json(batch).as_deref()));
    statements.push(db.prepare(SAMPLE_SQL).bind(&sample).map_err(unavailable)?);

    statements.push(
        db.prepare(DEVICE_UPDATE_SQL)
            .bind(&[
                db::int(device_id),
                db::int(now),
                db::int(batch.ts),
                db::opt_text(batch.location.as_deref()),
                db::opt_text(batch.firmware.as_deref()),
            ])
            .map_err(unavailable)?,
    );

    if !transitions.is_empty() {
        append_transition_statements(db, device_id, transitions, &mut statements, &mut events)?;
    }
    Ok(WriteBatch { statements, events })
}

#[inline(never)]
fn append_transition_statements(
    db: &D1Database,
    device_id: i64,
    transitions: Vec<Transition>,
    statements: &mut Vec<D1PreparedStatement>,
    events: &mut Vec<(usize, NewEvent)>,
) -> Result<(), ApiError> {
    for transition in transitions {
        // Insert the event BEFORE mutating `alert_state`, so its CAS guard
        // sees the state row from the read batch.
        if let Some(event) = transition.step.event {
            let mut values = vec![
                db::int(transition.rule_id),
                db::int(device_id),
                db::int(event.ts),
                db::text(event.kind.as_str()),
                db::opt_real(event.value),
                db::text(&event.title),
                db::text(&event.message),
                db::text(event.priority.as_str()),
            ];
            let sql = match &transition.prev {
                None => {
                    values.push(db::int(transition.rule_updated_at));
                    EVENT_SQL
                }
                Some(prev) => {
                    values.push(db::text(prev.state.as_str()));
                    values.push(db::int(prev.since));
                    values.push(db::int(transition.rule_updated_at));
                    EVENT_UPDATE_SQL
                }
            };
            statements.push(db.prepare(sql).bind(&values).map_err(unavailable)?);
            events.push((statements.len() - 1, event));
        }
        if let Some(state) = transition.step.state {
            let mut values = vec![
                db::int(transition.rule_id),
                db::int(device_id),
                db::text(state.state.as_str()),
                db::int(state.since),
                db::opt_real(state.value),
                db::opt_int(state.fired_at),
            ];
            let sql = match &transition.prev {
                None => {
                    values.push(db::int(transition.rule_updated_at));
                    STATE_SQL
                }
                Some(prev) => {
                    values.push(db::text(prev.state.as_str()));
                    values.push(db::int(prev.since));
                    values.push(db::int(transition.rule_updated_at));
                    STATE_UPDATE_SQL
                }
            };
            statements.push(db.prepare(sql).bind(&values).map_err(unavailable)?);
        }
    }
    Ok(())
}

/// Boxed batch-with-deadline helper shared by the read and write batches so
/// `ingest::handle` does not inline two copies of `select(batch, Delay)`.
async fn batch_within(
    db: &D1Database,
    deadline_ms: u64,
    statements: Vec<D1PreparedStatement>,
) -> Result<Vec<D1Result>, ApiError> {
    let fut: Boxed<'_, Result<Vec<D1Result>, ApiError>> =
        Box::pin(within(deadline_ms, db.batch(statements)));
    fut.await
}

/// Runs one D1 call against the shared deadline (milliseconds since the
/// epoch). An error or no answer in time is a 503. The call itself is not
/// cancelled: a write that was already sent may still commit.
async fn within<T>(
    deadline_ms: u64,
    work: impl Future<Output = worker::Result<T>>,
) -> Result<T, ApiError> {
    let left = deadline_ms.saturating_sub(db::now_ms());
    let work = pin!(work);
    let timeout = pin!(Delay::from(Duration::from_millis(left)));
    match select(work, timeout).await {
        Either::Left((result, _)) => result.map_err(unavailable),
        Either::Right(_) => Err(unavailable(format_args!(
            "no answer within {DB_BUDGET_MS} ms"
        ))),
    }
}

fn unavailable(detail: impl Display) -> ApiError {
    ApiError::database_unavailable(detail)
}

/// Validates metadata lengths and unknown-metric (`extra`) bounds on a parsed
/// batch before touching D1.
#[inline(never)]
pub fn validate_batch(batch: &Batch) -> Result<(), ApiError> {
    if batch.device_key.len() > MAX_LABEL_BYTES {
        return Err(ApiError::bad_request(format!(
            "device_id exceeds {MAX_LABEL_BYTES} bytes"
        )));
    }
    if batch.device_key.chars().any(|c| c.is_control()) {
        return Err(ApiError::bad_request(
            "device_id must not contain control characters",
        ));
    }
    if batch
        .location
        .as_deref()
        .is_some_and(|s| s.len() > MAX_LABEL_BYTES)
    {
        return Err(ApiError::bad_request(format!(
            "location exceeds {MAX_LABEL_BYTES} bytes"
        )));
    }
    if batch
        .firmware
        .as_deref()
        .is_some_and(|s| s.len() > MAX_LABEL_BYTES)
    {
        return Err(ApiError::bad_request(format!(
            "firmware exceeds {MAX_LABEL_BYTES} bytes"
        )));
    }
    if batch.extra.len() > MAX_EXTRA_METRICS {
        return Err(ApiError::bad_request(format!(
            "too many unknown metrics (max {MAX_EXTRA_METRICS})"
        )));
    }
    if let Some(json) = aqm_otlp::extra_json(batch) {
        if json.len() > MAX_EXTRA_JSON_BYTES {
            return Err(ApiError::bad_request(format!(
                "extra metrics JSON exceeds {MAX_EXTRA_JSON_BYTES} bytes"
            )));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

/// The alert steps of one packet as `(rule id, step)`, leaving out the ones
/// that change nothing.
///
/// - `threshold`: only if the sample is newer than every stored one
///   (`last_ts` is `None` for a device's first packet), with the rule's metric
///   from the packet and the sample time;
/// - `offline`: always, with `last_seen = now`, so "back on line" goes out at
///   once (firing is the schedule's job);
/// - `missing`: never (the schedule's job).
pub fn evaluate(
    rules: &[Rule],
    states: &[KeyedState],
    device_id: i64,
    batch: &Batch,
    last_ts: Option<i64>,
    now: i64,
) -> Vec<(i64, Step)> {
    evaluate_transitions(rules, states, device_id, batch, last_ts, now)
        .into_iter()
        .map(|t| (t.rule_id, t.step))
        .collect()
}

fn evaluate_transitions(
    rules: &[Rule],
    states: &[KeyedState],
    device_id: i64,
    batch: &Batch,
    last_ts: Option<i64>,
    now: i64,
) -> Vec<Transition> {
    let newest = last_ts.is_none_or(|last_ts| batch.ts > last_ts);
    rules
        .iter()
        .filter(|rule| aqm_alerts::applies(rule, device_id))
        .filter_map(|rule| {
            let prev = states
                .iter()
                .find(|s| s.rule_id == rule.id && s.device_id == device_id)
                .map(|s| &s.state);
            let step = match rule.kind {
                RuleKind::Threshold if newest => {
                    let value = rule
                        .metric
                        .as_deref()
                        .and_then(metric_index)
                        .and_then(|index| batch.values[index]);
                    aqm_alerts::step_threshold(rule, prev, value, batch.ts)
                }
                RuleKind::Offline => aqm_alerts::step_offline(rule, prev, now, now),
                _ => return None,
            };
            (step.state.is_some() || step.event.is_some()).then(|| Transition {
                rule_id: rule.id,
                rule_updated_at: rule.updated_at,
                prev: prev.cloned(),
                step,
            })
        })
        .collect()
}

/// The parser's reason with every quoted part (`"..."` or `` `...` ``)
/// replaced by "…": serde's messages quote pieces of the body, and the body
/// never goes to the log.
#[inline(never)]
pub fn redact(reason: &str) -> String {
    let mut out = String::with_capacity(reason.len());
    let mut chars = reason.chars();
    while let Some(c) = chars.next() {
        out.push(c);
        if c != '"' && c != '`' {
            continue;
        }
        let mut closed = false;
        while let Some(inner) = chars.next() {
            if inner == '\\' && c == '"' {
                chars.next();
            } else if inner == c {
                closed = true;
                break;
            }
        }
        out.push('…');
        if closed {
            out.push(c);
        }
    }
    out
}
