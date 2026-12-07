//! Read routes (design: "API", "Последние значения"). Read auth (`READ_TOKEN`
//! or `ADMIN_TOKEN`) is already checked by the router.
//!
//! Every handler sends one `batch()` (one D1 query against the per-invocation
//! limit, one consistent snapshot) and every statement in it reads a bounded
//! number of rows:
//!
//! - `samples`: one row, found through the primary key `(device_id, ts)`;
//! - `alert_events`: the newest [`EVENTS_PAGE`] rows through the integer
//!   primary key (there is no index on `ts`, so `ORDER BY ts` would scan);
//! - `devices`, `alert_rules`, `alert_state`: small tables (devices × rules),
//!   read whole where needed.
//!
//! Rows are read straight into the `aqm_model` JSON types: the SQL aliases are
//! the field names, and the text enums deserialize from their D1 spelling.
//!
//! D1 errors are 503 `database_unavailable`; a row that does not decode is a
//! 500 (a bug, not an outage).

use std::borrow::Cow;
use std::collections::BTreeMap;

use aqm_model::{
    ActiveAlertJson, AlertsResponse, DeviceJson, EventJson, LatestResponse, EVENTS_PAGE, METRICS,
    ONLINE_WINDOW_S,
};
use serde::Deserialize;
use serde_json::Value;
use worker::{console_warn, Context, Env, Request};

use crate::db::{self, D1Database, D1PreparedStatement, D1Result};
use crate::error::{json, ApiError, ApiResult};

/// `GET /v1/latest` → [`aqm_model::LatestResponse`].
///
/// `?device=<device_key>` picks the device; without it, the device with the
/// most recent `last_seen`. 404 `device_not_found` for an unknown key, 404
/// `no_data` when no device has sent anything yet or the device has no sample
/// left (all older than the retention period).
pub async fn latest(query: String, env: Env, _ctx: &Context) -> ApiResult {
    let key = device_param(&query)?;
    let db = db::database(&env)?;

    let statements = latest_statements(&db, key.as_deref())?;
    let results = db
        .batch(statements)
        .await
        .map_err(ApiError::database_unavailable)?;
    let [device, sample, alerts] = <[D1Result; 3]>::try_from(results).map_err(|r| {
        ApiError::internal(format!("batch returned {} results, expected 3", r.len()))
    })?;

    let Some(device) = first::<DeviceRow>(&device)? else {
        return Err(match key {
            Some(key) => device_not_found(&key),
            None => no_data("no device has sent data yet"),
        });
    };
    let Some(sample) = first::<SampleRow>(&sample)? else {
        return Err(no_data(format!(
            "device \"{}\" has no samples left",
            device.device_key
        )));
    };
    let alerts = rows::<ActiveAlertJson>(&alerts)?;

    let ts = sample.ts;
    let extra = sample.extra.clone();
    let mut values = sample.into_values();
    if let Some(extra) = extra.as_deref() {
        if let Err(reason) = merge_extra(&mut values, extra) {
            console_warn!(
                "samples.extra of device {:?} at {ts} ignored: {reason}",
                device.device_key
            );
        }
    }

    let now = db::now_s();
    let body = LatestResponse {
        device: device.into_json(now),
        ts,
        age_s: age_s(ts, now),
        values,
        alerts,
    };
    json(200, &body)
}

/// `GET /v1/alerts` → [`aqm_model::AlertsResponse`]: the active alerts of all
/// devices and the newest [`EVENTS_PAGE`] events, newest first.
pub async fn alerts(_req: Request, env: Env, _ctx: &Context) -> ApiResult {
    let db = db::database(&env)?;
    let statements = vec![
        db.prepare(ACTIVE_ALERTS_ALL_SQL),
        db.prepare(EVENTS_SQL)
            .bind(&[db::int(EVENTS_PAGE as i64)])
            .map_err(ApiError::internal)?,
    ];
    let results = db
        .batch(statements)
        .await
        .map_err(ApiError::database_unavailable)?;
    let [active, events] = <[D1Result; 2]>::try_from(results).map_err(|r| {
        ApiError::internal(format!("batch returned {} results, expected 2", r.len()))
    })?;

    let mut events = rows::<EventJson>(&events)?;
    sort_events(&mut events);
    let body = AlertsResponse {
        active: rows::<ActiveAlertJson>(&active)?,
        events,
    };
    json(200, &body)
}

// ---------------------------------------------------------------------------
// SQL
// ---------------------------------------------------------------------------

/// Device row, newest sample, active alerts: three statements, one snapshot.
fn latest_statements(
    db: &D1Database,
    key: Option<&str>,
) -> Result<Vec<D1PreparedStatement>, ApiError> {
    let sqls: [&'static str; 3] = match key {
        Some(_) => [
            LATEST_DEVICE_BY_KEY_SQL,
            LATEST_SAMPLE_BY_KEY_SQL,
            LATEST_ALERTS_BY_KEY_SQL,
        ],
        None => [
            LATEST_DEVICE_LAST_SQL,
            LATEST_SAMPLE_LAST_SQL,
            LATEST_ALERTS_LAST_SQL,
        ],
    };
    sqls.into_iter()
        .map(|sql| {
            let statement = db.prepare(sql);
            match key {
                Some(key) => statement.bind(&[db::text(key)]),
                None => Ok(statement),
            }
        })
        .collect::<worker::Result<_>>()
        .map_err(ApiError::internal)
}

const LATEST_DEVICE_LAST_SQL: &str =
    "SELECT device_key, location, firmware, last_seen FROM devices \
     WHERE id = (SELECT id FROM devices ORDER BY last_seen DESC, id DESC LIMIT 1)";

const LATEST_DEVICE_BY_KEY_SQL: &str =
    "SELECT device_key, location, firmware, last_seen FROM devices \
     WHERE id = (SELECT id FROM devices WHERE device_key = ?1)";

const LATEST_SAMPLE_LAST_SQL: &str = "SELECT ts, \
     temperature_celsius, humidity_percent, pm1_0_mass, pm2_5_mass, pm4_0_mass, pm10_mass, \
     pm0_5_count, pm1_0_count, pm2_5_count, pm4_0_count, pm10_count, typical_particle_size, \
     sps30_fan_cleaning_age, sps30_device_status, case_fan_speed, wifi_rssi, heap_free, extra \
     FROM samples \
     WHERE device_id = (SELECT id FROM devices ORDER BY last_seen DESC, id DESC LIMIT 1) \
     ORDER BY ts DESC LIMIT 1";

const LATEST_SAMPLE_BY_KEY_SQL: &str = "SELECT ts, \
     temperature_celsius, humidity_percent, pm1_0_mass, pm2_5_mass, pm4_0_mass, pm10_mass, \
     pm0_5_count, pm1_0_count, pm2_5_count, pm4_0_count, pm10_count, typical_particle_size, \
     sps30_fan_cleaning_age, sps30_device_status, case_fan_speed, wifi_rssi, heap_free, extra \
     FROM samples \
     WHERE device_id = (SELECT id FROM devices WHERE device_key = ?1) \
     ORDER BY ts DESC LIMIT 1";

const LATEST_ALERTS_LAST_SQL: &str = "SELECT st.rule_id AS rule_id, r.title AS title, \
     st.state AS state, COALESCE(st.fired_at, st.since) AS since, st.value AS value \
     FROM alert_state st JOIN alert_rules r ON r.id = st.rule_id \
     WHERE st.device_id = (SELECT id FROM devices ORDER BY last_seen DESC, id DESC LIMIT 1) \
       AND st.state IN ('firing', 'clearing') \
       AND r.enabled = 1 AND (r.device_id IS NULL OR r.device_id = st.device_id) \
     ORDER BY COALESCE(st.fired_at, st.since) DESC, st.rule_id, st.device_id";

const LATEST_ALERTS_BY_KEY_SQL: &str = "SELECT st.rule_id AS rule_id, r.title AS title, \
     st.state AS state, COALESCE(st.fired_at, st.since) AS since, st.value AS value \
     FROM alert_state st JOIN alert_rules r ON r.id = st.rule_id \
     WHERE st.device_id = (SELECT id FROM devices WHERE device_key = ?1) \
       AND st.state IN ('firing', 'clearing') \
       AND r.enabled = 1 AND (r.device_id IS NULL OR r.device_id = st.device_id) \
     ORDER BY COALESCE(st.fired_at, st.since) DESC, st.rule_id, st.device_id";

/// Rules in `firing` or `clearing` across all devices, as [`ActiveAlertJson`] rows.
/// Order: the most recently fired first.
const ACTIVE_ALERTS_ALL_SQL: &str = "SELECT st.rule_id AS rule_id, r.title AS title, \
     st.state AS state, COALESCE(st.fired_at, st.since) AS since, st.value AS value \
     FROM alert_state st JOIN alert_rules r ON r.id = st.rule_id \
     WHERE st.state IN ('firing', 'clearing') \
       AND r.enabled = 1 AND (r.device_id IS NULL OR r.device_id = st.device_id) \
     ORDER BY COALESCE(st.fired_at, st.since) DESC, st.rule_id, st.device_id";

/// The newest events by id (insertion order) through the primary key, as
/// [`EventJson`] rows; `?1` is the page size. [`sort_events`] orders them by
/// event time afterwards. `LEFT JOIN`: an event is listed even if its device
/// row were gone.
const EVENTS_SQL: &str = "SELECT e.id AS id, e.rule_id AS rule_id, \
        COALESCE(d.device_key, '') AS device, e.ts AS ts, e.kind AS kind, e.value AS value, \
        e.title AS title, e.message AS message, e.priority AS priority, \
        e.sent_at AS sent_at, e.attempts AS attempts, e.send_error AS send_error \
     FROM alert_events e LEFT JOIN devices d ON d.id = e.device_id \
     ORDER BY e.id DESC LIMIT ?1";

// ---------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------

/// `devices` columns needed for [`DeviceJson`].
#[derive(Clone, Debug, Deserialize)]
struct DeviceRow {
    device_key: String,
    location: Option<String>,
    firmware: Option<String>,
    last_seen: i64,
}

impl DeviceRow {
    fn into_json(self, now: i64) -> DeviceJson {
        DeviceJson {
            online: is_online(self.last_seen, now),
            id: self.device_key,
            location: self.location,
            firmware: self.firmware,
            last_seen: self.last_seen,
        }
    }
}

/// Typed `samples` row for `GET /v1/latest`: avoids pulling `serde_json::Value`
/// deserialization from `JsValue` into the hot `/v1/latest` cold-start path.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct SampleRow {
    #[serde(default)]
    pub ts: i64,
    #[serde(default)]
    pub temperature_celsius: Option<f64>,
    #[serde(default)]
    pub humidity_percent: Option<f64>,
    #[serde(default)]
    pub pm1_0_mass: Option<f64>,
    #[serde(default)]
    pub pm2_5_mass: Option<f64>,
    #[serde(default)]
    pub pm4_0_mass: Option<f64>,
    #[serde(default)]
    pub pm10_mass: Option<f64>,
    #[serde(default)]
    pub pm0_5_count: Option<f64>,
    #[serde(default)]
    pub pm1_0_count: Option<f64>,
    #[serde(default)]
    pub pm2_5_count: Option<f64>,
    #[serde(default)]
    pub pm4_0_count: Option<f64>,
    #[serde(default)]
    pub pm10_count: Option<f64>,
    #[serde(default)]
    pub typical_particle_size: Option<f64>,
    #[serde(default)]
    pub sps30_fan_cleaning_age: Option<f64>,
    #[serde(default)]
    pub sps30_device_status: Option<f64>,
    #[serde(default)]
    pub case_fan_speed: Option<f64>,
    #[serde(default)]
    pub wifi_rssi: Option<f64>,
    #[serde(default)]
    pub heap_free: Option<f64>,
    #[serde(default)]
    pub extra: Option<String>,
}

impl SampleRow {
    /// Extracts every finite metric column into a sorted map keyed by metric name.
    pub fn into_values(self) -> BTreeMap<String, f64> {
        let cols: [Option<f64>; aqm_model::METRIC_COUNT] = [
            self.temperature_celsius,
            self.humidity_percent,
            self.pm1_0_mass,
            self.pm2_5_mass,
            self.pm4_0_mass,
            self.pm10_mass,
            self.pm0_5_count,
            self.pm1_0_count,
            self.pm2_5_count,
            self.pm4_0_count,
            self.pm10_count,
            self.typical_particle_size,
            self.sps30_fan_cleaning_age,
            self.sps30_device_status,
            self.case_fan_speed,
            self.wifi_rssi,
            self.heap_free,
        ];
        METRICS
            .iter()
            .zip(cols)
            .filter_map(|(name, v)| Some(((*name).to_owned(), v.filter(|x| x.is_finite())?)))
            .collect()
    }
}

fn rows<T: for<'de> Deserialize<'de>>(result: &D1Result) -> Result<Vec<T>, ApiError> {
    result.results::<T>().map_err(ApiError::internal)
}

fn first<T: for<'de> Deserialize<'de>>(result: &D1Result) -> Result<Option<T>, ApiError> {
    Ok(rows::<T>(result)?.into_iter().next())
}

fn device_not_found(key: &str) -> ApiError {
    ApiError::new(
        404,
        "device_not_found",
        format!("no device with key \"{key}\""),
    )
}

fn no_data(message: impl Into<String>) -> ApiError {
    ApiError::new(404, "no_data", message)
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

/// Raw query string (without `?` or `#fragment`) from a serialized URL,
/// without pulling in the `url` / `idna` / `icu_*` crates.
pub fn query_of_url(raw_url: &str) -> &str {
    let before_hash = raw_url.split_once('#').map_or(raw_url, |(u, _)| u);
    before_hash.split_once('?').map_or("", |(_, q)| q)
}

/// The `device` query parameter from a raw query string: `None` if absent
/// (the device seen last), 400 if present but empty. The first one counts if
/// it is repeated. Decodes `application/x-www-form-urlencoded` (`+` and `%XX`).
pub fn device_param(query: &str) -> Result<Option<String>, ApiError> {
    for part in query.split('&') {
        if part.is_empty() {
            continue;
        }
        let (raw_name, raw_value) = part.split_once('=').unwrap_or((part, ""));
        if decode_form(raw_name) != "device" {
            continue;
        }
        let value = decode_form(raw_value);
        if value.is_empty() {
            return Err(ApiError::bad_request(
                "device must not be empty; omit it for the device seen last",
            ));
        }
        return Ok(Some(value.into_owned()));
    }
    Ok(None)
}

fn decode_form(input: &str) -> Cow<'_, str> {
    let bytes = input.as_bytes();
    if !bytes.iter().any(|&b| b == b'+' || b == b'%') {
        return Cow::Borrowed(input);
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    match String::from_utf8(out) {
        Ok(s) => Cow::Owned(s),
        Err(err) => Cow::Owned(String::from_utf8_lossy(err.as_bytes()).into_owned()),
    }
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// The device counts as online while its last packet is at most
/// [`ONLINE_WINDOW_S`] old (server clock).
pub fn is_online(last_seen: i64, now: i64) -> bool {
    now.saturating_sub(last_seen) <= ONLINE_WINDOW_S
}

/// Server time minus the sample time. A sample time slightly ahead of the
/// server clock (allowed up to `MAX_CLOCK_SKEW_S`) reads as 0, not negative.
pub fn age_s(ts: i64, now: i64) -> i64 {
    now.saturating_sub(ts).max(0)
}

/// Adds the entries of `samples.extra` (a JSON object of name → number) to
/// `values`. Entries that are not finite numbers are skipped, and so are names
/// of [`METRICS`]: those come only from their own column. `Err` (nothing
/// added) if the text is not a JSON object.
#[inline(never)]
pub fn merge_extra(values: &mut BTreeMap<String, f64>, extra: &str) -> Result<(), String> {
    let parsed: Value =
        serde_json::from_slice(extra.as_bytes()).map_err(|err| format!("not JSON: {err}"))?;
    let Value::Object(entries) = parsed else {
        return Err("not a JSON object".to_owned());
    };
    for (name, value) in entries {
        if name.is_empty() || METRICS.contains(&name.as_str()) {
            continue;
        }
        if let Some(number) = value.as_f64().filter(|v| v.is_finite()) {
            values.insert(name, number);
        }
    }
    Ok(())
}

/// Newest first by event time, then by id (the later recorded first).
pub fn sort_events(events: &mut [EventJson]) {
    events.sort_by(|a, b| b.ts.cmp(&a.ts).then(b.id.cmp(&a.id)));
}
