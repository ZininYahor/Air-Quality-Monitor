//! The 5-minute schedule (wrangler.jsonc `triggers.crons`): offline and missing
//! rules, notification retries, 30-day cleanup (design: "Уведомления",
//! "Отправка и повтор", "Хранение").
//!
//! Every run does these steps in order. A step that fails is logged and the
//! next one still runs; the run never fails as a whole.
//!
//! 1. Read the retry candidates: events Pushover has not taken
//!    (`sent_at` and `send_error` both NULL), younger than [`RETRY_WINDOW_S`]
//!    and at least [`FRESH_GRACE_S`] old, oldest first.
//! 2. Evaluate every enabled `offline` and `missing` rule for every device it
//!    applies to, and write the transitions and their events in one batch.
//! 3. Send the retries and this run's new events in id order (oldest first),
//!    one after another, at most [`MAX_SENDS_PER_RUN`]. Sending stops at the
//!    first message Pushover does not take: after a 5xx or no answer the rest
//!    would most likely fail too, and after a 4xx Pushover must not be asked
//!    again soon. What is left is retried by the next run.
//! 4. On the first run of each hour (by the scheduled time), delete `samples`
//!    and `alert_events` older than [`RETENTION_S`].
//!
//! No notification goes out twice:
//! - A transition is a compare-and-swap. The event is inserted and the state
//!   written only if `alert_state` still holds the row this run read. If
//!   another run or the ingest path got there first, both statements do
//!   nothing.
//! - Every send goes through [`notify::deliver`], as the ingest path's do. It
//!   first claims the row: `attempts + 1`, only if `attempts` still has the
//!   value this run read and the row is not settled. Of two senders that read
//!   the row together, only one sends; if the ingest path claimed a new event
//!   first, this run skips it, and the other way round.
//! - Known gap: a run that reads the row while another sender is sending it
//!   (claimed, outcome not yet recorded) would send it again. Two runs need to
//!   start out of turn for that (runs are 5 minutes apart and one lasts
//!   seconds, at most one 10 s timeout per send); against the ingest path,
//!   [`FRESH_GRACE_S`] covers it, except for an event of a sample that reaches
//!   the Worker more than that after its time stamp (see the `notify` module).
//!
//! Free-plan budget per run: at most 5 + 2 × [`MAX_SENDS_PER_RUN`] D1 queries
//! (a batch counts as one) and [`MAX_SENDS_PER_RUN`] subrequests. A run with
//! nothing to do writes no rows. The last log line of every run gives the D1
//! queries, rows read and rows written.

use std::collections::HashMap;

use aqm_model::{
    metric_index, NewEvent, Rule, RuleKind, RuleState, SendOutcome, METRICS, ONLINE_WINDOW_S,
    RETENTION_S, RETRY_WINDOW_S,
};
use serde::Deserialize;
use worker::{
    console_error, console_log, console_warn, D1Database, D1PreparedStatement, Env,
    ScheduleContext, ScheduledEvent,
};

use crate::db::{self, int, opt_int, opt_real, text, IdRow, Tally, RULE_COLUMNS, STATE_COLUMNS};
use crate::notify::{self, Delivery};
use crate::Boxed;

/// Seconds between runs (`*/5 * * * *`).
pub const INTERVAL_S: i64 = 300;

/// Most messages sent in one run. Each is one subrequest and up to two D1
/// queries; the free plan allows 50 of each per invocation.
pub const MAX_SENDS_PER_RUN: usize = 10;

/// An unsent event is a retry candidate only once it is this old (by its `ts`,
/// the sample time). The ingest path sends its own new events right after
/// answering the device and waits at most `pushover::TIMEOUT_MS` for Pushover;
/// this keeps the schedule from reading an event while the ingest path is
/// sending it, and keeps a retry well over Pushover's 5 seconds after the
/// previous attempt. It is shorter than
/// [`INTERVAL_S`], so an event this schedule could not send is retried on its
/// next run.
pub const FRESH_GRACE_S: i64 = 120;

/// Retry candidates come from the partial index `idx_alert_events_unsent`
/// (migrations/0002): only unsettled events inside the retry window without an
/// active in-flight claim lease are read.
const RETRY_SQL: &str = "SELECT id, kind, ts, value, title, message, priority, attempts \
     FROM alert_events \
     WHERE sent_at IS NULL AND send_error IS NULL AND ts > ?1 AND ts <= ?2 \
       AND (claimed_at IS NULL OR claimed_at <= ?3) \
     ORDER BY id LIMIT ?4";

/// While a `missing` rule is not firing, its lookup reaches this much further
/// back than `hold_s`, so the "fired" message can say how long the metric has
/// been gone (the engine's suggestion).
pub const MISSING_EXTRA_LOOKBACK_S: i64 = 900;

/// Rules this schedule evaluates (`threshold` runs on every packet instead).
const SCHEDULED_RULES: &str = "enabled = 1 AND kind IN ('offline', 'missing')";

const DEVICES_SQL: &str = "SELECT id, first_seen, last_seen, last_ts FROM devices ORDER BY id";

/// `?1` rule, `?2` device; the values `?3`..`?8`.
const INSERT_EVENT_SQL: &str = "INSERT INTO alert_events \
     (rule_id, device_id, ts, kind, value, title, message, priority) \
     SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8";

/// Guard for an event when this run saw no `alert_state` row: still none, and
/// the rule is still enabled with the same `updated_at` (`?9`).
const NO_STATE_GUARD: &str = " WHERE NOT EXISTS \
     (SELECT 1 FROM alert_state WHERE rule_id = ?1 AND device_id = ?2) \
     AND EXISTS (SELECT 1 FROM alert_rules WHERE id = ?1 AND enabled = 1 AND updated_at = ?9) \
     RETURNING id";

/// Guard for an event when this run saw a row: it still holds `?9` / `?10` and
/// the rule is still enabled with the same `updated_at` (`?11`).
const SAME_STATE_GUARD: &str = " WHERE EXISTS (SELECT 1 FROM alert_state \
     WHERE rule_id = ?1 AND device_id = ?2 AND state = ?9 AND since = ?10) \
     AND EXISTS (SELECT 1 FROM alert_rules WHERE id = ?1 AND enabled = 1 AND updated_at = ?11) \
     RETURNING id";

const INSERT_STATE_SQL: &str = "INSERT INTO alert_state \
     (rule_id, device_id, state, since, value, fired_at) \
     SELECT ?1, ?2, ?3, ?4, ?5, ?6 \
     WHERE EXISTS (SELECT 1 FROM alert_rules WHERE id = ?1 AND enabled = 1 AND updated_at = ?7) \
     ON CONFLICT (rule_id, device_id) DO NOTHING";

const UPDATE_STATE_SQL: &str = "UPDATE alert_state \
     SET state = ?3, since = ?4, value = ?5, fired_at = ?6 \
     WHERE rule_id = ?1 AND device_id = ?2 AND state = ?7 AND since = ?8 \
       AND EXISTS (SELECT 1 FROM alert_rules WHERE id = ?1 AND enabled = 1 AND updated_at = ?9)";

/// Through the primary key `(device_id, ts)`: one range per device, so only
/// the rows being deleted are read.
const DELETE_SAMPLES_SQL: &str =
    "DELETE FROM samples WHERE device_id IN (SELECT id FROM devices) AND ts < ?1";

/// A full scan, but of a small table and once an hour.
const DELETE_EVENTS_SQL: &str = "DELETE FROM alert_events WHERE ts < ?1";

pub async fn run(event: ScheduledEvent, env: Env, _ctx: ScheduleContext) {
    let scheduled_s = scheduled_seconds(event.schedule());
    let db = match db::database(&env) {
        Ok(db) => db,
        Err(err) => {
            console_error!(
                "cron: {}",
                err.log_line().unwrap_or_else(|| err.to_string())
            );
            return;
        }
    };
    let now = db::now_s();
    let mut tally = Tally::default();

    let retries = retry_candidates(&db, now, &mut tally)
        .await
        .unwrap_or_else(|err| {
            console_error!("cron: reading the retry candidates failed: {err}");
            Vec::new()
        });

    let evaluation = evaluate(&db, now, &mut tally).await.unwrap_or_else(|err| {
        console_error!("cron: evaluating offline and missing rules failed: {err}");
        Evaluation::default()
    });

    // Sending and the cleanup are boxed ([`Boxed`]): most runs send nothing
    // and clean nothing, so they never compile that code. An empty queue
    // sends nothing.
    let queue = send_queue(retries, evaluation.fresh, MAX_SENDS_PER_RUN);
    let queued = queue.len();
    let sent = if queue.is_empty() {
        0
    } else {
        let send: Boxed<'_, usize> = Box::pin(send_all(&env, &db, queue, &mut tally));
        send.await
    };

    let cleanup = if is_cleanup_run(scheduled_s) {
        let cleanup: Boxed<'_, worker::Result<String>> = Box::pin(cleanup(&db, now, &mut tally));
        match cleanup.await {
            Ok(done) => done,
            Err(err) => {
                console_error!("cron: cleanup failed: {err}");
                "failed".to_owned()
            }
        }
    } else {
        "not this run".to_owned()
    };

    console_log!(
        "cron {} at {scheduled_s}: {} rules, {} devices, {} transitions; sent {sent} of {queued}; \
         cleanup {cleanup}; D1 {} queries, {} rows read, {} rows written",
        event.cron(),
        evaluation.rules,
        evaluation.devices,
        evaluation.transitions,
        tally.queries,
        tally.rows_read,
        tally.rows_written
    );
}

// ---------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Deserialize)]
struct DeviceRow {
    id: i64,
    first_seen: i64,
    last_seen: i64,
    last_ts: i64,
}

#[derive(Deserialize)]
struct TsRow {
    ts: i64,
}

/// An event to send: its row id, `attempts` as this run read it, and the event.
#[derive(Clone, Debug, PartialEq)]
pub struct Outgoing {
    pub id: i64,
    pub attempts: i64,
    pub event: NewEvent,
}

// ---------------------------------------------------------------------------
// Step 1: retry candidates
// ---------------------------------------------------------------------------

async fn retry_candidates(
    db: &D1Database,
    now: i64,
    tally: &mut Tally,
) -> worker::Result<Vec<Outgoing>> {
    let window = (
        now.saturating_sub(RETRY_WINDOW_S),
        now.saturating_sub(FRESH_GRACE_S),
    );
    let lease_cutoff = now.saturating_sub(notify::CLAIM_LEASE_S);
    let statement = db.prepare(RETRY_SQL).bind(&[
        int(window.0),
        int(window.1),
        int(lease_cutoff),
        int(MAX_SENDS_PER_RUN as i64),
    ])?;
    tally.query();
    let result = statement.all().await?;
    tally.add(&result);

    let events = db::events_with_attempts(&result)?;
    Ok(events
        .into_iter()
        .map(|(stored, attempts)| Outgoing {
            id: stored.id,
            attempts,
            event: stored.event,
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Step 2: offline and missing rules
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Evaluation {
    rules: usize,
    devices: usize,
    /// Transitions written (the others were taken by another writer).
    transitions: usize,
    /// Events inserted by this run, to send now.
    fresh: Vec<Outgoing>,
}

/// One rule for one device.
struct Pair<'a> {
    rule: &'a Rule,
    device: &'a DeviceRow,
    prev: Option<&'a RuleState>,
}

/// A step that changes something, with the state and rule version it was
/// computed from.
struct Transition {
    rule_id: i64,
    rule_updated_at: i64,
    device_id: i64,
    prev: Option<RuleState>,
    state: Option<RuleState>,
    event: Option<NewEvent>,
}

async fn evaluate(db: &D1Database, now: i64, tally: &mut Tally) -> worker::Result<Evaluation> {
    tally.query();
    let read = db
        .batch(vec![
            db.prepare(DEVICES_SQL),
            db.prepare(format!(
                "SELECT {RULE_COLUMNS} FROM alert_rules WHERE {SCHEDULED_RULES} ORDER BY id"
            )),
            db.prepare(format!(
                "SELECT {STATE_COLUMNS} FROM alert_state \
                 WHERE rule_id IN (SELECT id FROM alert_rules WHERE {SCHEDULED_RULES})"
            )),
        ])
        .await?;
    tally.add_all(&read);
    let (Some(devices), Some(rules), Some(states)) = (read.first(), read.get(1), read.get(2))
    else {
        return Err(worker::Error::RustError(
            "D1 batch returned too few results".into(),
        ));
    };
    let devices: Vec<DeviceRow> = devices.results()?;
    let rules = db::rules(rules)?;
    let states: HashMap<(i64, i64), RuleState> = db::states(states)?
        .into_iter()
        .map(|keyed| ((keyed.rule_id, keyed.device_id), keyed.state))
        .collect();

    let mut evaluation = Evaluation {
        rules: rules.len(),
        devices: devices.len(),
        ..Evaluation::default()
    };
    let pairs: Vec<Pair> = devices
        .iter()
        .flat_map(|device| {
            rules
                .iter()
                .filter(|rule| aqm_alerts::applies(rule, device.id))
                .map(|rule| Pair {
                    rule,
                    device,
                    prev: states.get(&(rule.id, device.id)),
                })
        })
        .collect();
    if pairs.is_empty() {
        return Ok(evaluation);
    }

    // Boxed ([`Boxed`]): a run without rules never compiles these two.
    let lookups: Boxed<'_, HashMap<usize, Option<i64>>> =
        Box::pin(missing_lookups(db, &pairs, now, tally));
    let metric_ts = lookups.await;
    let transitions: Vec<Transition> = pairs
        .iter()
        .enumerate()
        .filter_map(|(i, pair)| {
            let (rule, device, prev) = (pair.rule, pair.device, pair.prev);
            let step = match rule.kind {
                RuleKind::Offline => aqm_alerts::step_offline(rule, prev, device.last_seen, now),
                // A pair without a lookup (device off line, unknown metric,
                // failed lookup) is skipped this run.
                RuleKind::Missing => aqm_alerts::step_missing(
                    rule,
                    prev,
                    device.first_seen,
                    device.last_seen,
                    device.last_ts,
                    *metric_ts.get(&i)?,
                    now,
                ),
                RuleKind::Threshold => return None,
            };
            (step.state.is_some() || step.event.is_some()).then(|| Transition {
                rule_id: rule.id,
                rule_updated_at: rule.updated_at,
                device_id: device.id,
                prev: prev.cloned(),
                state: step.state,
                event: step.event,
            })
        })
        .collect();
    if transitions.is_empty() {
        return Ok(evaluation);
    }

    let write: Boxed<'_, worker::Result<(usize, Vec<Outgoing>)>> =
        Box::pin(write_transitions(db, &transitions, tally));
    let (written, fresh) = write.await?;
    evaluation.transitions = written;
    evaluation.fresh = fresh;
    Ok(evaluation)
}

/// Newest sample time with the rule's metric, by pair index, for every
/// `missing` pair whose device is on line. A pair without an entry is not
/// evaluated this run. A failed lookup batch is logged and leaves the map
/// empty, so `offline` rules are still evaluated.
async fn missing_lookups(
    db: &D1Database,
    pairs: &[Pair<'_>],
    now: i64,
    tally: &mut Tally,
) -> HashMap<usize, Option<i64>> {
    let mut lookups = Vec::new();
    let mut statements = Vec::new();
    for (i, pair) in pairs.iter().enumerate() {
        if pair.rule.kind != RuleKind::Missing || !is_online(pair.device.last_seen, now) {
            continue;
        }
        let Some(column) = metric_column(pair.rule) else {
            console_warn!(
                "cron: rule {}: metric {:?} has no column in samples; rule skipped",
                pair.rule.id,
                pair.rule.metric
            );
            continue;
        };
        let from = lookup_from(pair.rule, pair.prev, pair.device.last_ts);
        let sql = format!(
            "SELECT ts FROM samples WHERE device_id = ?1 AND ts >= ?2 AND {column} IS NOT NULL \
             ORDER BY ts DESC LIMIT 1"
        );
        match db.prepare(sql).bind(&[int(pair.device.id), int(from)]) {
            Ok(statement) => {
                lookups.push(i);
                statements.push(statement);
            }
            Err(err) => console_error!("cron: rule {}: lookup not prepared: {err}", pair.rule.id),
        }
    }
    if statements.is_empty() {
        return HashMap::new();
    }

    tally.query();
    let results = match db.batch(statements).await {
        Ok(results) => results,
        Err(err) => {
            console_error!("cron: missing-metric lookups failed, missing rules skipped: {err}");
            return HashMap::new();
        }
    };
    tally.add_all(&results);
    let mut found = HashMap::new();
    for (i, result) in lookups.into_iter().zip(results.iter()) {
        match result.results::<TsRow>() {
            Ok(rows) => {
                found.insert(i, rows.first().map(|row| row.ts));
            }
            Err(err) => console_error!("cron: missing-metric lookup unreadable: {err}"),
        }
    }
    found
}

/// Writes all transitions in one batch (one transaction). Returns how many
/// were written and the events inserted, ready to send.
async fn write_transitions(
    db: &D1Database,
    transitions: &[Transition],
    tally: &mut Tally,
) -> worker::Result<(usize, Vec<Outgoing>)> {
    let mut statements = Vec::new();
    // (index of the event insert in the batch, transition)
    let mut inserts = Vec::new();
    for transition in transitions {
        if let Some(event) = &transition.event {
            inserts.push((statements.len(), transition));
            statements.push(event_insert(db, transition, event)?);
        }
        if let Some(state) = &transition.state {
            statements.push(state_write(db, transition, state)?);
        }
    }

    tally.query();
    let results = db.batch(statements).await?;
    tally.add_all(&results);

    let mut fresh = Vec::new();
    let mut skipped = 0;
    for (index, transition) in inserts {
        let inserted = match results.get(index) {
            Some(result) => result.results::<IdRow>()?.first().map(|row| row.id),
            None => None,
        };
        match (inserted, &transition.event) {
            (Some(id), Some(event)) => fresh.push(Outgoing {
                id,
                attempts: notify::NEW_EVENT_ATTEMPTS,
                event: event.clone(),
            }),
            _ => {
                skipped += 1;
                console_log!(
                    "cron: rule {} device {}: state changed by another writer; skipped",
                    transition.rule_id,
                    transition.device_id
                );
            }
        }
    }
    let written = transitions.len().saturating_sub(skipped);
    Ok((written, fresh))
}

fn event_insert(
    db: &D1Database,
    transition: &Transition,
    event: &NewEvent,
) -> worker::Result<D1PreparedStatement> {
    let mut values = vec![
        int(transition.rule_id),
        int(transition.device_id),
        int(event.ts),
        text(event.kind.as_str()),
        opt_real(event.value),
        text(&event.title),
        text(&event.message),
        text(event.priority.as_str()),
    ];
    let guard = match &transition.prev {
        None => {
            values.push(int(transition.rule_updated_at));
            NO_STATE_GUARD
        }
        Some(prev) => {
            values.push(text(prev.state.as_str()));
            values.push(int(prev.since));
            values.push(int(transition.rule_updated_at));
            SAME_STATE_GUARD
        }
    };
    db.prepare(format!("{INSERT_EVENT_SQL}{guard}"))
        .bind(&values)
}

fn state_write(
    db: &D1Database,
    transition: &Transition,
    state: &RuleState,
) -> worker::Result<D1PreparedStatement> {
    let mut values = vec![
        int(transition.rule_id),
        int(transition.device_id),
        text(state.state.as_str()),
        int(state.since),
        opt_real(state.value),
        opt_int(state.fired_at),
    ];
    let sql = match &transition.prev {
        None => {
            values.push(int(transition.rule_updated_at));
            INSERT_STATE_SQL
        }
        Some(prev) => {
            values.push(text(prev.state.as_str()));
            values.push(int(prev.since));
            values.push(int(transition.rule_updated_at));
            UPDATE_STATE_SQL
        }
    };
    db.prepare(sql).bind(&values)
}

// ---------------------------------------------------------------------------
// Step 3: sending
// ---------------------------------------------------------------------------

/// Sends one after another through [`notify::deliver`]; returns how many
/// Pushover accepted. A row another sender took is passed over.
async fn send_all(env: &Env, db: &D1Database, queue: Vec<Outgoing>, tally: &mut Tally) -> usize {
    let total = queue.len();
    let mut accepted = 0;
    for (done, item) in queue.iter().enumerate() {
        match notify::deliver(env, db, item.id, item.attempts, &item.event, tally).await {
            Ok(Delivery::Sent(SendOutcome::Accepted)) => accepted += 1,
            Ok(Delivery::Sent(_)) => {
                let left = total.saturating_sub(done + 1);
                if left > 0 {
                    console_warn!("cron: not accepted; {left} more wait for the next run");
                }
                break;
            }
            Ok(Delivery::Skipped) => {}
            Err(err) => {
                console_error!(
                    "alert event {}: {err}; sending stopped for this run",
                    item.id
                );
                break;
            }
        }
    }
    accepted
}

// ---------------------------------------------------------------------------
// Step 4: cleanup
// ---------------------------------------------------------------------------

/// Deletes rows older than [`RETENTION_S`]. Returns what each delete removed
/// and read, for the run's log line.
async fn cleanup(db: &D1Database, now: i64, tally: &mut Tally) -> worker::Result<String> {
    let cutoff = now.saturating_sub(RETENTION_S);
    let statements = vec![
        db.prepare(DELETE_SAMPLES_SQL).bind(&[int(cutoff)])?,
        db.prepare(DELETE_EVENTS_SQL).bind(&[int(cutoff)])?,
    ];
    tally.query();
    let results = db.batch(statements).await?;
    tally.add_all(&results);
    let usage = |i: usize| {
        let meta = results
            .get(i)
            .and_then(|result| result.meta().ok().flatten());
        let deleted = meta.as_ref().and_then(|meta| meta.changes).unwrap_or(0);
        let read = meta.as_ref().and_then(|meta| meta.rows_read).unwrap_or(0);
        (deleted, read)
    };
    let (samples, samples_read) = usage(0);
    let (events, events_read) = usage(1);
    Ok(format!(
        "deleted {samples} samples ({samples_read} rows read), \
         {events} events ({events_read} rows read)"
    ))
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

/// `ScheduledEvent::schedule()` is in milliseconds.
pub fn scheduled_seconds(schedule_ms: f64) -> i64 {
    // `as` saturates, and NaN becomes 0.
    (schedule_ms / 1000.0).floor() as i64
}

/// Cleanup runs on the first run of each hour: the one scheduled within the
/// first [`INTERVAL_S`] seconds of the hour.
pub fn is_cleanup_run(scheduled_s: i64) -> bool {
    scheduled_s.rem_euclid(3600) < INTERVAL_S
}

/// The device counts as on line for `missing` rules, as in
/// `aqm_alerts::step_missing`; off line, the rule cannot change.
pub fn is_online(last_seen: i64, now: i64) -> bool {
    now.saturating_sub(last_seen) <= ONLINE_WINDOW_S
}

/// The `samples` column of a rule's metric. Only names from [`METRICS`] ever
/// reach SQL.
pub fn metric_column(rule: &Rule) -> Option<&'static str> {
    let index = metric_index(rule.metric.as_deref()?)?;
    METRICS.get(index).copied()
}

/// Oldest sample time the `missing` lookup reads. A firing rule only needs to
/// know whether the metric is back within `hold_s`; otherwise the lookup goes
/// [`MISSING_EXTRA_LOOKBACK_S`] further for the "fired" message.
pub fn lookup_from(rule: &Rule, prev: Option<&RuleState>, last_ts: i64) -> i64 {
    let active = prev.is_some_and(|prev| prev.state.is_active());
    let extra = if active { 0 } else { MISSING_EXTRA_LOOKBACK_S };
    last_ts
        .saturating_sub(rule.hold_s.max(0))
        .saturating_sub(extra)
}

/// What this run sends: retries and new events in id order (the order they
/// happened), each once, at most `cap`.
pub fn send_queue(retries: Vec<Outgoing>, fresh: Vec<Outgoing>, cap: usize) -> Vec<Outgoing> {
    let mut queue: Vec<Outgoing> = retries.into_iter().chain(fresh).collect();
    queue.sort_by_key(|item| item.id);
    queue.dedup_by_key(|item| item.id);
    queue.truncate(cap);
    queue
}
