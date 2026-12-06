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
    metric_index, Batch, NewEvent, Rule, RuleKind, Step, MAX_BODY_BYTES, METRIC_COUNT,
};
use futures_util::future::{select, Either};
use futures_util::StreamExt;
use serde::Deserialize;
use worker::{
    console_error, console_warn, Context, D1Database, D1PreparedStatement, D1Result, Delay, Env,
    Request,
};

use crate::db::{self, IdRow, KeyedState};
use crate::error::{self, ApiError, ApiResult};
use crate::{forward, notify, Boxed};

/// All database work of one packet must finish within this many milliseconds.
pub const DB_BUDGET_MS: u64 = 3_000;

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

/// Write batch: one changed `alert_state` row. Skipped if the rule was deleted
/// since the read, so a deletion never fails the batch.
pub const STATE_SQL: &str = "INSERT INTO alert_state \
     (rule_id, device_id, state, since, value, fired_at) \
     SELECT ?1, ?2, ?3, ?4, ?5, ?6 WHERE EXISTS (SELECT 1 FROM alert_rules WHERE id = ?1) \
     ON CONFLICT (rule_id, device_id) DO UPDATE SET \
       state = excluded.state, since = excluded.since, \
       value = excluded.value, fired_at = excluded.fired_at";

/// Write batch: one new `alert_events` row, returning its id (no row if the
/// rule was deleted since the read).
pub const EVENT_SQL: &str = "INSERT INTO alert_events \
     (rule_id, device_id, ts, kind, value, title, message, priority) \
     SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8 WHERE EXISTS (SELECT 1 FROM alert_rules WHERE id = ?1) \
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

    let stored = store(&env, &batch, now).await?;

    if stored.new_sample {
        if let Some(target) = forward::Target::from_env(&env) {
            ctx.wait_until(target.send(body));
        }
    }
    for (id, event) in stored.events {
        ctx.wait_until(send_event(env.clone(), id, event));
    }
    error::static_json(200, "{}")
}

/// The body, refused with 413 when `Content-Length` or the bytes actually sent
/// exceed `MAX_BODY_BYTES` (reading stops there). A request without a body
/// gives an empty one, which the parser refuses.
async fn read_body(req: &mut Request) -> Result<Vec<u8>, ApiError> {
    let declared = req
        .headers()
        .get("Content-Length")
        .ok()
        .flatten()
        .and_then(|value| value.trim().parse::<u64>().ok());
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

/// Sends one stored event after the answer, unless the schedule has claimed
/// it first; `notify::deliver` logs what happened. The D1 usage is not logged.
async fn send_event(env: Env, id: i64, event: NewEvent) {
    match db::database(&env) {
        Ok(db) => {
            let mut tally = db::Tally::default();
            let delivery = notify::deliver(
                &env,
                &db,
                id,
                notify::NEW_EVENT_ATTEMPTS,
                &event,
                &mut tally,
            )
            .await;
            // The schedule retries an event that is neither accepted nor refused.
            if let Err(err) = delivery {
                console_error!("alert event {id}: delivery stopped: {err}");
            }
        }
        Err(err) => console_error!("alert event {id}: not sent: {err}"),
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

async fn store(env: &Env, batch: &Batch, now: i64) -> Result<Stored, ApiError> {
    let db = db::database(env)?;
    let deadline = db::now_ms() + DB_BUDGET_MS;

    let read = within(deadline, db.batch(read_statements(&db, &batch.device_key)?)).await?;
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
        None => (
            within(deadline, insert_device(&db, batch, now)).await?,
            None,
        ),
    };

    let steps = evaluate(&rules, &states, device_id, batch, last_ts, now);
    let write = write_statements(&db, device_id, batch, now, steps)?;
    let results = within(deadline, db.batch(write.statements)).await?;

    // `changes` of the sample insert: 0 = the sample was already stored.
    let new_sample = results
        .first()
        .and_then(|result| result.meta().ok().flatten())
        .and_then(|meta| meta.changes)
        .is_none_or(|changes| changes > 0);
    let mut events = Vec::with_capacity(write.events.len());
    for (index, event) in write.events {
        match results.get(index).map(|result| result.results::<IdRow>()) {
            Some(Ok(rows)) => events.extend(rows.into_iter().next().map(|row| (row.id, event))),
            // The row is stored; the schedule's retry sends it.
            Some(Err(err)) => console_error!("ingest: id of a new alert event unknown: {err}"),
            None => console_error!("ingest: write batch: wrong result count"),
        }
    }
    Ok(Stored { new_sample, events })
}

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

/// Inserts the device of a first packet; its id.
async fn insert_device(db: &D1Database, batch: &Batch, now: i64) -> worker::Result<i64> {
    let result = db
        .prepare(NEW_DEVICE_SQL)
        .bind(&[
            db::text(&batch.device_key),
            db::opt_text(batch.location.as_deref()),
            db::opt_text(batch.firmware.as_deref()),
            db::int(now),
            db::int(batch.ts),
        ])?
        .all()
        .await?;
    result
        .results::<IdRow>()?
        .into_iter()
        .next()
        .map(|row| row.id)
        .ok_or_else(|| worker::Error::RustError("new device: no id returned".into()))
}

/// The write batch, and for each new event the index of its statement.
struct WriteBatch {
    statements: Vec<D1PreparedStatement>,
    events: Vec<(usize, NewEvent)>,
}

fn write_statements(
    db: &D1Database,
    device_id: i64,
    batch: &Batch,
    now: i64,
    steps: Vec<(i64, Step)>,
) -> Result<WriteBatch, ApiError> {
    let mut statements = Vec::with_capacity(2 + 2 * steps.len());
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

    for (rule_id, step) in steps {
        if let Some(state) = step.state {
            statements.push(
                db.prepare(STATE_SQL)
                    .bind(&[
                        db::int(rule_id),
                        db::int(device_id),
                        db::text(state.state.as_str()),
                        db::int(state.since),
                        db::opt_real(state.value),
                        db::opt_int(state.fired_at),
                    ])
                    .map_err(unavailable)?,
            );
        }
        if let Some(event) = step.event {
            statements.push(
                db.prepare(EVENT_SQL)
                    .bind(&[
                        db::int(rule_id),
                        db::int(device_id),
                        db::int(event.ts),
                        db::text(event.kind.as_str()),
                        db::opt_real(event.value),
                        db::text(&event.title),
                        db::text(&event.message),
                        db::text(event.priority.as_str()),
                    ])
                    .map_err(unavailable)?,
            );
            events.push((statements.len() - 1, event));
        }
    }
    Ok(WriteBatch { statements, events })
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
            (step.state.is_some() || step.event.is_some()).then_some((rule.id, step))
        })
        .collect()
}

/// The parser's reason with every quoted part (`"..."` or `` `...` ``)
/// replaced by "…": serde's messages quote pieces of the body, and the body
/// never goes to the log.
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
