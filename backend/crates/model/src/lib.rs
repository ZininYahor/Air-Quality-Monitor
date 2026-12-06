//! Shared vocabulary of the backend: the D1 schema mirrored as Rust types and
//! the JSON shapes of the API. No behaviour lives here.
//!
//! What the fields mean is defined in `docs/backend-design.html`; the tables are
//! in `backend/migrations/0001_init.sql`. All times are Unix seconds, UTC.

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Metrics
// ---------------------------------------------------------------------------

/// Number of metric columns in `samples`.
pub const METRIC_COUNT: usize = 17;

/// Metric names exactly as the firmware sends them, in the column order of `samples`.
pub const METRICS: [&str; METRIC_COUNT] = [
    "temperature_celsius",
    "humidity_percent",
    "pm1_0_mass",
    "pm2_5_mass",
    "pm4_0_mass",
    "pm10_mass",
    "pm0_5_count",
    "pm1_0_count",
    "pm2_5_count",
    "pm4_0_count",
    "pm10_count",
    "typical_particle_size",
    "sps30_fan_cleaning_age",
    "sps30_device_status",
    "case_fan_speed",
    "wifi_rssi",
    "heap_free",
];

/// Unit shown to a person next to a value, same order as [`METRICS`].
/// Empty for `sps30_device_status`, which is a sum of flags.
pub const METRIC_UNITS: [&str; METRIC_COUNT] = [
    "°C",
    "%",
    "µg/m³",
    "µg/m³",
    "µg/m³",
    "µg/m³",
    "#/cm³",
    "#/cm³",
    "#/cm³",
    "#/cm³",
    "#/cm³",
    "µm",
    "ч",
    "",
    "об/мин",
    "dBm",
    "Б",
];

/// Position of a metric in [`METRICS`], or `None` for a name the schema does not know.
pub fn metric_index(name: &str) -> Option<usize> {
    METRICS.iter().position(|m| *m == name)
}

// ---------------------------------------------------------------------------
// Ingest
// ---------------------------------------------------------------------------

/// Device key used when a packet carries no `device_id` attribute.
pub const DEFAULT_DEVICE_KEY: &str = "default";

/// A request body larger than this is refused with 413 before it is parsed.
pub const MAX_BODY_BYTES: usize = 64 * 1024;

/// The sample time comes from the device clock unless it differs from the
/// server clock by more than this; then the server time is used.
pub const MAX_CLOCK_SKEW_S: i64 = 600;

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
    /// Values by [`METRICS`] index; `None` = the packet did not carry this metric.
    pub values: [Option<f64>; METRIC_COUNT],
    /// Metrics the schema does not know, in packet order. Stored as JSON in `samples.extra`.
    pub extra: Vec<(String, f64)>,
}

// ---------------------------------------------------------------------------
// Text enums: stored as lowercase text in D1, same spelling in JSON
// ---------------------------------------------------------------------------

macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $text)] $variant),+
        }

        impl $name {
            /// The spelling stored in D1 and used in JSON.
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }

            /// Reads the D1 / JSON spelling; `None` for anything else.
            pub fn from_text(text: &str) -> Option<Self> {
                match text { $($text => Some(Self::$variant),)+ _ => None }
            }
        }
    };
}

text_enum! {
    /// `alert_rules.kind`.
    RuleKind { Threshold => "threshold", Offline => "offline", Missing => "missing" }
}

text_enum! {
    /// `alert_rules.op`: the value is bad when it is above (`gt`) or below (`lt`) `fire_at`.
    Op { Gt => "gt", Lt => "lt" }
}

text_enum! {
    /// Loudness of a notification: `alert_rules.priority`, `alert_events.priority`.
    Priority { Quiet => "quiet", Normal => "normal", High => "high" }
}

impl Priority {
    /// The Pushover `priority` value: -1, 0 or 1.
    pub fn pushover(self) -> i8 {
        match self {
            Priority::Quiet => -1,
            Priority::Normal => 0,
            Priority::High => 1,
        }
    }
}

text_enum! {
    /// `alert_state.state`.
    AlertState { Ok => "ok", Pending => "pending", Firing => "firing", Clearing => "clearing" }
}

impl AlertState {
    /// A rule counts as an active alert from the moment it fires until it is back to `ok`.
    pub fn is_active(self) -> bool {
        matches!(self, AlertState::Firing | AlertState::Clearing)
    }
}

text_enum! {
    /// `alert_events.kind`.
    EventKind { Fired => "fired", Resolved => "resolved" }
}

// ---------------------------------------------------------------------------
// Alerts: rows
// ---------------------------------------------------------------------------

/// Row of `alert_rules`.
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub id: i64,
    /// `None` = the rule applies to every device.
    pub device_id: Option<i64>,
    pub kind: RuleKind,
    /// Metric name from [`METRICS`]; set for `threshold` and `missing`.
    pub metric: Option<String>,
    /// Set for `threshold`.
    pub op: Option<Op>,
    /// Set for `threshold`.
    pub fire_at: Option<f64>,
    /// Hysteresis for `threshold`; `None` = same as `fire_at`.
    pub clear_at: Option<f64>,
    /// Seconds the condition must hold.
    pub hold_s: i64,
    pub title: String,
    pub priority: Priority,
    pub enabled: bool,
    pub updated_at: i64,
}

/// Row of `alert_state` without its key (rule, device).
#[derive(Clone, Debug, PartialEq)]
pub struct RuleState {
    pub state: AlertState,
    /// When the current state began.
    pub since: i64,
    /// The value at the moment of the transition into this state.
    pub value: Option<f64>,
    /// When the alert fired. Set while the state is `firing` or `clearing`, so the
    /// "resolved" text can say how long it lasted; `None` otherwise.
    pub fired_at: Option<i64>,
}

/// An event to insert into `alert_events`. It is self-contained: a retry needs
/// neither the rule nor the samples.
#[derive(Clone, Debug, PartialEq)]
pub struct NewEvent {
    pub kind: EventKind,
    pub ts: i64,
    pub value: Option<f64>,
    /// Notification title, built from the rule title at the time of the event.
    pub title: String,
    /// Notification text at the time of the event.
    pub message: String,
    /// Loudness at the time of the event; `resolved` events are always `quiet`.
    pub priority: Priority,
}

/// Result of evaluating one rule for one device.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Step {
    /// `Some` = write this row to `alert_state`; `None` = nothing changed, no write.
    pub state: Option<RuleState>,
    /// `Some` = insert this event and send its notification.
    pub event: Option<NewEvent>,
}

/// The fields of one Pushover request, besides `token` and `user`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PushoverMessage {
    pub title: String,
    pub message: String,
    pub priority: i8,
    /// Time of the event, not of the send.
    pub timestamp: i64,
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

/// What came of one attempt to send a notification.
#[derive(Clone, Debug, PartialEq)]
pub enum SendOutcome {
    /// HTTP 200: Pushover queued the message. Store `sent_at`.
    Accepted,
    /// HTTP 4xx (429 included): never retry. Store the reason in `send_error`.
    /// `status` is `None` when no request was made (a key or the URL is missing).
    Refused { status: Option<u16>, reason: String },
    /// HTTP 5xx or no answer: the schedule retries while the event is younger
    /// than [`RETRY_WINDOW_S`].
    Failed { status: Option<u16>, reason: String },
}

/// How long the schedule keeps retrying a notification that failed.
pub const RETRY_WINDOW_S: i64 = 3600;

/// Everything older than this is deleted by the schedule: `samples`, `alert_events`.
pub const RETENTION_S: i64 = 30 * 24 * 3600;
