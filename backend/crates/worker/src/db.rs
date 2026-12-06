//! Small D1 helpers shared by every module: the database handle, the clock,
//! a usage tally, values to bind, and reading `alert_rules` / `alert_state` / `alert_events`
//! rows into the `aqm_model` types. Each module writes its own queries.
//!
//! Binding: D1 has no BigInt, and `JsValue::from(i64)` makes one, so bind
//! integers with [`int`] (a JS number; exact up to 2^53).
//!
//! Reading: select exactly [`RULE_COLUMNS`], [`STATE_COLUMNS`] or
//! [`EVENT_COLUMNS`] (names must match, order does not), run `.all()`, then
//! pass the result to [`rules`], [`states`] or [`events`].

use aqm_model::{AlertState, EventKind, NewEvent, Op, Priority, Rule, RuleKind, RuleState};
use serde::Deserialize;
use wasm_bindgen::JsValue;
use worker::{D1Database, D1Result, Env};

use crate::error::ApiError;

/// Name of the D1 binding in wrangler.jsonc.
pub const BINDING: &str = "DB";

/// The database. A missing binding is a 503 `database_unavailable`.
pub fn database(env: &Env) -> Result<D1Database, ApiError> {
    env.d1(BINDING).map_err(ApiError::database_unavailable)
}

/// Server time, Unix seconds UTC. (Inside a Worker the clock only advances
/// across I/O, so two calls in one CPU slice return the same value.)
pub fn now_s() -> i64 {
    (now_ms() / 1000) as i64
}

/// Server time, Unix milliseconds: `Date.now()`, the value
/// `worker::Date::now().as_millis()` gives, without constructing a `Date`
/// object (V8 sets up its date cache for the first one an isolate makes).
pub fn now_ms() -> u64 {
    worker::js_sys::Date::now() as u64
}

// ---------------------------------------------------------------------------
// D1 usage
// ---------------------------------------------------------------------------

/// D1 queries, rows read and rows written, summed over several queries (the
/// schedule logs one per run).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub queries: usize,
    pub rows_read: usize,
    pub rows_written: usize,
}

impl Tally {
    /// Counts a query (a batch is one) before it runs, so failed ones count too.
    pub fn query(&mut self) {
        self.queries += 1;
    }

    /// Adds a result's rows; a result without readable metadata adds nothing.
    pub fn add(&mut self, result: &D1Result) {
        if let Ok(Some(meta)) = result.meta() {
            self.rows_read += meta.rows_read.unwrap_or(0);
            self.rows_written += meta.rows_written.unwrap_or(0);
        }
    }

    pub fn add_all(&mut self, results: &[D1Result]) {
        results.iter().for_each(|result| self.add(result));
    }
}

// ---------------------------------------------------------------------------
// Values to bind
// ---------------------------------------------------------------------------

pub fn int(value: i64) -> JsValue {
    JsValue::from_f64(value as f64)
}

pub fn opt_int(value: Option<i64>) -> JsValue {
    value.map_or(JsValue::NULL, int)
}

pub fn real(value: f64) -> JsValue {
    JsValue::from_f64(value)
}

pub fn opt_real(value: Option<f64>) -> JsValue {
    value.map_or(JsValue::NULL, real)
}

pub fn text(value: &str) -> JsValue {
    JsValue::from_str(value)
}

pub fn opt_text(value: Option<&str>) -> JsValue {
    value.map_or(JsValue::NULL, text)
}

// ---------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------

/// Columns of `alert_rules` that [`rules`] reads.
pub const RULE_COLUMNS: &str =
    "id, device_id, kind, metric, op, fire_at, clear_at, hold_s, title, priority, enabled, updated_at";

/// Columns of `alert_state` that [`states`] reads.
pub const STATE_COLUMNS: &str = "rule_id, device_id, state, since, value, fired_at";

/// Columns of `alert_events` that [`events`] reads.
pub const EVENT_COLUMNS: &str = "id, kind, ts, value, title, message, priority";

/// A single-column `id` row (`RETURNING id`, `SELECT id ...`).
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct IdRow {
    pub id: i64,
}

/// An `alert_state` row with its key.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyedState {
    pub rule_id: i64,
    pub device_id: i64,
    pub state: RuleState,
}

/// An `alert_events` row as needed to (re)send it: its id and the event.
#[derive(Clone, Debug, PartialEq)]
pub struct StoredEvent {
    pub id: i64,
    pub event: NewEvent,
}

/// Rows of a query that selected [`RULE_COLUMNS`].
pub fn rules(result: &D1Result) -> worker::Result<Vec<Rule>> {
    convert(result.results::<RuleRow>()?, RuleRow::into_rule)
}

/// Rows of a query that selected [`RULE_COLUMNS`] plus `device_key`.
pub fn rules_with_device_keys(
    result: &D1Result,
) -> worker::Result<Vec<(Rule, Option<String>)>> {
    convert(result.results::<RuleWithKeyRow>()?, |row| {
        let (rule_row, key) = row.split();
        Ok((rule_row.into_rule()?, key))
    })
}

/// Rows of a query that selected [`EVENT_COLUMNS`] plus `attempts`.
pub fn events_with_attempts(result: &D1Result) -> worker::Result<Vec<(StoredEvent, i64)>> {
    convert(result.results::<EventWithAttemptsRow>()?, |row| {
        let (event_row, attempts) = row.split();
        Ok((event_row.into_event()?, attempts))
    })
}

/// Rows of a query that selected [`STATE_COLUMNS`].
pub fn states(result: &D1Result) -> worker::Result<Vec<KeyedState>> {
    convert(result.results::<StateRow>()?, StateRow::into_state)
}

/// Rows of a query that selected [`EVENT_COLUMNS`].
pub fn events(result: &D1Result) -> worker::Result<Vec<StoredEvent>> {
    convert(result.results::<EventRow>()?, EventRow::into_event)
}

fn convert<R, T>(rows: Vec<R>, f: fn(R) -> Result<T, String>) -> worker::Result<Vec<T>> {
    rows.into_iter()
        .map(|row| f(row).map_err(worker::Error::RustError))
        .collect()
}

/// `alert_rules` as D1 returns it: text enums as text, `enabled` as 0/1.
#[derive(Clone, Debug, Deserialize)]
pub struct RuleRow {
    pub id: i64,
    pub device_id: Option<i64>,
    pub kind: String,
    pub metric: Option<String>,
    pub op: Option<String>,
    pub fire_at: Option<f64>,
    pub clear_at: Option<f64>,
    pub hold_s: i64,
    pub title: String,
    pub priority: String,
    pub enabled: i64,
    pub updated_at: i64,
}

#[derive(Deserialize)]
struct RuleWithKeyRow {
    id: i64,
    device_id: Option<i64>,
    kind: String,
    metric: Option<String>,
    op: Option<String>,
    fire_at: Option<f64>,
    clear_at: Option<f64>,
    hold_s: i64,
    title: String,
    priority: String,
    enabled: i64,
    updated_at: i64,
    device_key: Option<String>,
}

impl RuleWithKeyRow {
    fn split(self) -> (RuleRow, Option<String>) {
        (
            RuleRow {
                id: self.id,
                device_id: self.device_id,
                kind: self.kind,
                metric: self.metric,
                op: self.op,
                fire_at: self.fire_at,
                clear_at: self.clear_at,
                hold_s: self.hold_s,
                title: self.title,
                priority: self.priority,
                enabled: self.enabled,
                updated_at: self.updated_at,
            },
            self.device_key,
        )
    }
}

impl RuleRow {
    pub fn into_rule(self) -> Result<Rule, String> {
        Ok(Rule {
            id: self.id,
            device_id: self.device_id,
            kind: parse("alert_rules.kind", &self.kind, RuleKind::from_text)?,
            metric: self.metric,
            op: self
                .op
                .as_deref()
                .map(|op| parse("alert_rules.op", op, Op::from_text))
                .transpose()?,
            fire_at: self.fire_at,
            clear_at: self.clear_at,
            hold_s: self.hold_s,
            title: self.title,
            priority: parse("alert_rules.priority", &self.priority, Priority::from_text)?,
            enabled: self.enabled != 0,
            updated_at: self.updated_at,
        })
    }
}

/// `alert_state` as D1 returns it.
#[derive(Clone, Debug, Deserialize)]
pub struct StateRow {
    pub rule_id: i64,
    pub device_id: i64,
    pub state: String,
    pub since: i64,
    pub value: Option<f64>,
    pub fired_at: Option<i64>,
}

impl StateRow {
    pub fn into_state(self) -> Result<KeyedState, String> {
        Ok(KeyedState {
            rule_id: self.rule_id,
            device_id: self.device_id,
            state: RuleState {
                state: parse("alert_state.state", &self.state, AlertState::from_text)?,
                since: self.since,
                value: self.value,
                fired_at: self.fired_at,
            },
        })
    }
}

/// `alert_events` as D1 returns it (the columns needed to send it).
#[derive(Clone, Debug, Deserialize)]
pub struct EventRow {
    pub id: i64,
    pub kind: String,
    pub ts: i64,
    pub value: Option<f64>,
    pub title: String,
    pub message: String,
    pub priority: String,
}

#[derive(Deserialize)]
struct EventWithAttemptsRow {
    id: i64,
    kind: String,
    ts: i64,
    value: Option<f64>,
    title: String,
    message: String,
    priority: String,
    attempts: i64,
}

impl EventWithAttemptsRow {
    fn split(self) -> (EventRow, i64) {
        (
            EventRow {
                id: self.id,
                kind: self.kind,
                ts: self.ts,
                value: self.value,
                title: self.title,
                message: self.message,
                priority: self.priority,
            },
            self.attempts,
        )
    }
}

impl EventRow {
    pub fn into_event(self) -> Result<StoredEvent, String> {
        Ok(StoredEvent {
            id: self.id,
            event: NewEvent {
                kind: parse("alert_events.kind", &self.kind, EventKind::from_text)?,
                ts: self.ts,
                value: self.value,
                title: self.title,
                message: self.message,
                priority: parse("alert_events.priority", &self.priority, Priority::from_text)?,
            },
        })
    }
}

fn parse<T>(column: &str, text: &str, from_text: fn(&str) -> Option<T>) -> Result<T, String> {
    from_text(text).ok_or_else(|| format!("{column}: unknown value {text:?}"))
}
