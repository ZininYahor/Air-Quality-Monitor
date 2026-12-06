//! Alert domain types: D1 rows, engine steps, Pushover payloads and retention constants.

use serde::Serialize;

use crate::enums::{AlertState, EventKind, Op, Priority, RuleKind};

/// Row of `alert_rules`.
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub id: i64,
    /// `None` = the rule applies to every device.
    pub device_id: Option<i64>,
    pub kind: RuleKind,
    /// Metric name from [`crate::METRICS`]; set for `threshold` and `missing`.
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
