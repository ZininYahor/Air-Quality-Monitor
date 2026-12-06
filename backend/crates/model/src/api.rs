//! Ingest constants/batch and HTTP API JSON shapes.

use serde::{Deserialize, Serialize};

use crate::enums::{AlertState, EventKind, Op, Priority, RuleKind};
use crate::metrics::METRIC_COUNT;

// ---------------------------------------------------------------------------
// Ingest
// ---------------------------------------------------------------------------

/// Device key used when a packet carries no `device_id` attribute.
pub const DEFAULT_DEVICE_KEY: &str = "default";

/// A request body larger than this is refused with 413 before it is parsed.
pub const MAX_BODY_BYTES: usize = 64 * 1024;

/// The sample time comes from the device clock when it is at most this many
/// seconds behind the server clock (and at most [`MAX_FUTURE_CLOCK_SKEW_S`]
/// ahead); otherwise the server time is used.
pub const MAX_CLOCK_SKEW_S: i64 = 600;

/// Maximum seconds a device timestamp may run ahead of the server clock before
/// falling back to server time (prevents a briefly fast clock from pinning
/// `devices.last_ts` in the future after NTP steps back).
pub const MAX_FUTURE_CLOCK_SKEW_S: i64 = 30;

/// `GET /v1/latest` reports the device as online while its last packet is at
/// most this old (three send intervals of 50 s).
pub const ONLINE_WINDOW_S: i64 = 150;

/// One accepted packet: one row of `samples` plus what updates `devices`.
#[derive(Clone, Debug, PartialEq)]
pub struct Batch {
    /// Datapoint attribute `device_id`; [`DEFAULT_DEVICE_KEY`] if the packet has none.
    pub device_key: String,
    /// Datapoint attribute `location`.
    pub location: Option<String>,
    /// Resource attribute `service.version`.
    pub firmware: Option<String>,
    /// Sample time after the clock rule ([`MAX_CLOCK_SKEW_S`]).
    pub ts: i64,
    /// Values by [`crate::METRICS`] index; `None` = the packet did not carry this metric.
    pub values: [Option<f64>; METRIC_COUNT],
    /// Metrics the schema does not know, in packet order. Stored as JSON in `samples.extra`.
    pub extra: Vec<(String, f64)>,
}

// ---------------------------------------------------------------------------
// API JSON
// ---------------------------------------------------------------------------

/// Every error answer: `{"error": {"code": "...", "message": "..."}}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: ErrorDetail,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ErrorDetail {
    /// Stable machine-readable code, snake_case: `unauthorized`, `bad_request`,
    /// `payload_too_large`, `not_found`, `invalid_rule`, `database_unavailable`, ...
    pub code: String,
    pub message: String,
}

/// `GET /v1/latest`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LatestResponse {
    pub device: DeviceJson,
    /// Time of the newest sample.
    pub ts: i64,
    /// Server time minus `ts`.
    pub age_s: i64,
    /// Metric name to value, for every metric of the newest sample that has a value,
    /// including the ones from `extra`.
    pub values: std::collections::BTreeMap<String, f64>,
    /// Rules that are firing or clearing for this device.
    pub alerts: Vec<ActiveAlertJson>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceJson {
    /// `devices.device_key`.
    pub id: String,
    pub location: Option<String>,
    pub firmware: Option<String>,
    pub last_seen: i64,
    /// `last_seen` is at most [`ONLINE_WINDOW_S`] old.
    pub online: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActiveAlertJson {
    pub rule_id: i64,
    pub title: String,
    pub state: AlertState,
    /// When the alert fired (`alert_state.fired_at`), also while it is clearing.
    pub since: i64,
    pub value: Option<f64>,
}

/// `GET /v1/alerts`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AlertsResponse {
    /// Same items as `alerts` in [`LatestResponse`], for all devices.
    pub active: Vec<ActiveAlertJson>,
    /// The newest [`EVENTS_PAGE`] events, newest first.
    pub events: Vec<EventJson>,
}

/// How many events `GET /v1/alerts` returns.
pub const EVENTS_PAGE: usize = 50;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventJson {
    pub id: i64,
    pub rule_id: i64,
    /// `devices.device_key`.
    pub device: String,
    pub ts: i64,
    pub kind: EventKind,
    pub value: Option<f64>,
    pub title: String,
    pub message: String,
    pub priority: Priority,
    /// When Pushover accepted the notification; `null` = not accepted (yet).
    pub sent_at: Option<i64>,
    pub attempts: i64,
    /// Why Pushover refused it; set = no more retries.
    pub send_error: Option<String>,
}

/// One rule in `GET /v1/alerts/rules` (`{"rules": [...]}`), and the answer of `PUT`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RuleJson {
    pub id: i64,
    #[serde(flatten)]
    pub body: RuleInput,
    pub updated_at: i64,
}

/// `GET /v1/alerts/rules`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RulesResponse {
    pub rules: Vec<RuleJson>,
}

/// Body of `PUT /v1/alerts/rules/{id}`. The id comes from the path.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RuleInput {
    /// `devices.device_key`; `null` or absent = every device.
    #[serde(default)]
    pub device: Option<String>,
    pub kind: RuleKind,
    #[serde(default)]
    pub metric: Option<String>,
    #[serde(default)]
    pub op: Option<Op>,
    #[serde(default)]
    pub fire_at: Option<f64>,
    #[serde(default)]
    pub clear_at: Option<f64>,
    pub hold_s: i64,
    pub title: String,
    #[serde(default = "default_priority")]
    pub priority: Priority,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_priority() -> Priority {
    Priority::Normal
}

fn default_enabled() -> bool {
    true
}

/// `POST /v1/alerts/test`: what Pushover answered to a test notification.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TestResponse {
    /// Pushover accepted the message (HTTP 200).
    pub accepted: bool,
    /// HTTP status from Pushover; `null` if there was no answer.
    pub status: Option<u16>,
    /// Pushover's error text, or a description of the network failure.
    pub error: Option<String>,
}
