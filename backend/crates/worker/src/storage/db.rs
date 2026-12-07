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
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use wasm_bindgen::{JsCast, JsValue};
use worker::js_sys::{self, Reflect};
use worker::Env;

use crate::error::ApiError;
use crate::js::{d1_batch_json, d1_query_json};

/// Name of the D1 binding in wrangler.jsonc.
pub const BINDING: &str = "DB";

/// Bind parameter value serialized once per batch into JSON, avoiding per-value
/// wasm↔JS `JsValue` and `Array.set` crossings.
#[derive(Clone, Debug)]
pub enum Param {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
}

impl Serialize for Param {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Param::Null => serializer.serialize_none(),
            Param::Int(n) => serializer.serialize_i64(*n),
            Param::Real(v) => serializer.serialize_f64(*v),
            Param::Text(s) => serializer.serialize_str(s),
        }
    }
}

/// Lightweight handle over Cloudflare's JS `D1Database` binding that sends an
/// entire batch's SQL + bind parameters and receives all results + metadata in
/// one wasm↔JS round-trip (`d1_batch_json`), eliminating `serde_wasm_bindgen`
/// and per-column JS crossings.
#[derive(Clone, Debug)]
pub struct D1Database(JsValue);

#[derive(Clone, Debug)]
pub struct D1PreparedStatement {
    db: JsValue,
    sql: String,
    params: Vec<Param>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct D1ResultMeta {
    #[serde(default)]
    pub changes: Option<usize>,
    #[serde(default)]
    pub rows_read: Option<usize>,
    #[serde(default)]
    pub rows_written: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct D1Result {
    #[serde(default)]
    results: Option<Box<RawValue>>,
    #[serde(default)]
    meta: Option<D1ResultMeta>,
}

impl D1Database {
    pub fn prepare<T: Into<String>>(&self, query: T) -> D1PreparedStatement {
        D1PreparedStatement {
            db: self.0.clone(),
            sql: query.into(),
            params: Vec::new(),
        }
    }

    pub async fn batch(
        &self,
        statements: Vec<D1PreparedStatement>,
    ) -> worker::Result<Vec<D1Result>> {
        let specs: Vec<(&str, &[Param])> = statements
            .iter()
            .map(|s| (s.sql.as_str(), s.params.as_slice()))
            .collect();
        let spec_json = serde_json::to_string(&specs)
            .map_err(|err| worker::Error::RustError(format!("D1 batch encode: {err}")))?;
        let promise = d1_batch_json(&self.0, &spec_json).map_err(js_err)?;
        let value = js_sys::futures::JsFuture::from(promise)
            .await
            .map_err(js_err)?;
        decode_batch(value)
    }
}

impl D1PreparedStatement {
    pub fn bind(mut self, values: &[Param]) -> worker::Result<D1PreparedStatement> {
        self.params = values.to_vec();
        Ok(self)
    }

    pub async fn all(&self) -> worker::Result<D1Result> {
        self.exec(false).await
    }

    pub async fn run(&self) -> worker::Result<D1Result> {
        self.exec(true).await
    }

    async fn exec(&self, is_run: bool) -> worker::Result<D1Result> {
        let params_json = if self.params.is_empty() {
            None
        } else {
            Some(
                serde_json::to_string(&self.params)
                    .map_err(|err| worker::Error::RustError(format!("D1 bind encode: {err}")))?,
            )
        };
        let promise =
            d1_query_json(&self.db, &self.sql, params_json.as_deref(), is_run).map_err(js_err)?;
        let value = js_sys::futures::JsFuture::from(promise)
            .await
            .map_err(js_err)?;
        decode_single(value)
    }
}

impl D1Result {
    pub fn results<T: for<'de> Deserialize<'de>>(&self) -> worker::Result<Vec<T>> {
        let Some(raw) = self.results.as_deref() else {
            return Ok(Vec::new());
        };
        serde_json::from_slice(raw.get().as_bytes())
            .map_err(|err| worker::Error::RustError(format!("D1 row decode: {err}")))
    }

    pub fn meta(&self) -> worker::Result<Option<D1ResultMeta>> {
        Ok(self.meta.clone())
    }
}

#[inline(never)]
fn decode_batch(value: JsValue) -> worker::Result<Vec<D1Result>> {
    let text = value
        .as_string()
        .ok_or_else(|| worker::Error::RustError("D1 batch returned non-string JSON".into()))?;
    serde_json::from_slice(text.as_bytes())
        .map_err(|err| worker::Error::RustError(format!("D1 JSON decode: {err}")))
}

#[inline(never)]
fn decode_single(value: JsValue) -> worker::Result<D1Result> {
    let text = value
        .as_string()
        .ok_or_else(|| worker::Error::RustError("D1 query returned non-string JSON".into()))?;
    serde_json::from_slice(text.as_bytes())
        .map_err(|err| worker::Error::RustError(format!("D1 JSON decode: {err}")))
}

fn js_err(err: JsValue) -> worker::Error {
    if let Some(js_error) = err.dyn_ref::<js_sys::Error>() {
        let msg: String = js_error.message().into();
        return worker::Error::RustError(msg);
    }
    worker::Error::RustError(format!("{err:?}"))
}

/// The database. A missing binding is a 503 `database_unavailable`.
pub fn database(env: &Env) -> Result<D1Database, ApiError> {
    let binding = Reflect::get(env.as_ref(), &JsValue::from_str(BINDING))
        .map_err(|err| ApiError::database_unavailable(js_err(err)))?;
    if binding.is_undefined() || binding.is_null() {
        return Err(ApiError::database_unavailable(format!(
            "D1 binding `{BINDING}` is not configured"
        )));
    }
    Ok(D1Database(binding))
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

pub fn int(value: i64) -> Param {
    Param::Int(value)
}

pub fn opt_int(value: Option<i64>) -> Param {
    value.map_or(Param::Null, Param::Int)
}

pub fn real(value: f64) -> Param {
    Param::Real(value)
}

pub fn opt_real(value: Option<f64>) -> Param {
    value.map_or(Param::Null, Param::Real)
}

pub fn text(value: &str) -> Param {
    Param::Text(value.to_owned())
}

pub fn opt_text(value: Option<&str>) -> Param {
    value.map_or(Param::Null, text)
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
pub fn rules_with_device_keys(result: &D1Result) -> worker::Result<Vec<(Rule, Option<String>)>> {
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
