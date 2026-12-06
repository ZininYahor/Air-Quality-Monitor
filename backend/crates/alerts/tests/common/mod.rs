//! Shared fixtures for the integration tests of `aqm-alerts`.
//!
//! Every test file does `mod common;`, so each one uses only part of this.
#![allow(dead_code)]

use aqm_model::{
    metric_index, AlertState, NewEvent, Op, Priority, Rule, RuleInput, RuleKind, RuleState, Step,
    METRIC_UNITS,
};

/// A fixed "now" (Unix seconds); tests add offsets to it.
pub const T0: i64 = 1_796_211_600;

/// The unit of a metric, taken from the model (never typed by hand).
pub fn unit(metric: &str) -> &'static str {
    METRIC_UNITS[metric_index(metric).expect("known metric")]
}

/// The micro sign exactly as the model spells it.
pub fn micro() -> char {
    unit("pm2_5_mass")
        .chars()
        .next()
        .expect("unit starts with the micro sign")
}

/// A bare rule of the given kind; tests fill in what they need.
pub fn rule(kind: RuleKind) -> Rule {
    Rule {
        id: 1,
        device_id: None,
        kind,
        metric: None,
        op: None,
        fire_at: None,
        clear_at: None,
        hold_s: 300,
        title: String::new(),
        priority: Priority::Normal,
        enabled: true,
        updated_at: 0,
    }
}

/// `pm2_5_mass > 35`, back to normal at 25 or below, held 300 s.
pub fn pm25_rule() -> Rule {
    Rule {
        metric: Some("pm2_5_mass".into()),
        op: Some(Op::Gt),
        fire_at: Some(35.0),
        clear_at: Some(25.0),
        title: "PM2.5 высокий".into(),
        ..rule(RuleKind::Threshold)
    }
}

/// An `offline` rule that fires after 600 s of silence.
pub fn offline_rule() -> Rule {
    Rule {
        hold_s: 600,
        title: "Датчик молчит".into(),
        ..rule(RuleKind::Offline)
    }
}

/// A `missing` rule for `pm2_5_mass` that fires after a 600 s gap.
pub fn missing_rule() -> Rule {
    Rule {
        metric: Some("pm2_5_mass".into()),
        hold_s: 600,
        title: "Сенсор частиц не отвечает".into(),
        ..rule(RuleKind::Missing)
    }
}

/// One threshold rule per direction, with values placed around its thresholds.
///
/// `gt`: fire above 35, normal at 25 or below.
/// `lt`: fire below 35, normal at 45 or above.
pub struct Dir {
    pub name: &'static str,
    pub rule: Rule,
    /// Clearly bad.
    pub bad: f64,
    /// Exactly `fire_at`: not bad.
    pub at_fire: f64,
    /// Between `fire_at` and `clear_at`: neither bad nor normal.
    pub band: f64,
    /// Exactly `clear_at`: normal.
    pub at_clear: f64,
    /// Clearly normal.
    pub normal: f64,
}

impl Dir {
    /// Values that do not start an alert.
    pub fn not_bad(&self) -> [f64; 4] {
        [self.at_fire, self.band, self.at_clear, self.normal]
    }

    /// Values that do not count as back to normal.
    pub fn not_normal(&self) -> [f64; 3] {
        [self.bad, self.at_fire, self.band]
    }

    pub fn unit(&self) -> &'static str {
        unit(self.rule.metric.as_deref().unwrap())
    }

    /// The value as the notification shows it: one decimal, decimal comma, unit.
    pub fn text(&self, v: f64) -> String {
        format!("{} {}", format!("{v:.1}").replace('.', ","), self.unit())
    }
}

pub fn dirs() -> [Dir; 2] {
    let gt = Dir {
        name: "gt",
        rule: pm25_rule(),
        bad: 40.0,
        at_fire: 35.0,
        band: 30.0,
        at_clear: 25.0,
        normal: 20.0,
    };
    let lt = Dir {
        name: "lt",
        rule: Rule {
            metric: Some("humidity_percent".into()),
            op: Some(Op::Lt),
            fire_at: Some(35.0),
            clear_at: Some(45.0),
            title: "Сухой воздух".into(),
            ..rule(RuleKind::Threshold)
        },
        bad: 30.0,
        at_fire: 35.0,
        band: 40.0,
        at_clear: 45.0,
        normal: 50.0,
    };
    [gt, lt]
}

// Literal states. `value` is not what the tests look at, so it is a fixed number.

pub fn state(
    state: AlertState,
    since: i64,
    value: Option<f64>,
    fired_at: Option<i64>,
) -> RuleState {
    RuleState {
        state,
        since,
        value,
        fired_at,
    }
}

pub fn ok_row(since: i64) -> RuleState {
    state(AlertState::Ok, since, Some(10.0), None)
}

pub fn pending(since: i64) -> RuleState {
    state(AlertState::Pending, since, Some(40.0), None)
}

pub fn firing(since: i64, fired_at: i64) -> RuleState {
    state(AlertState::Firing, since, Some(40.0), Some(fired_at))
}

pub fn clearing(since: i64, fired_at: i64) -> RuleState {
    state(AlertState::Clearing, since, Some(20.0), Some(fired_at))
}

/// Every possible stored row, including "no row".
pub fn all_states(since: i64, fired_at: i64) -> Vec<Option<RuleState>> {
    vec![
        None,
        Some(ok_row(since)),
        Some(pending(since)),
        Some(firing(since, fired_at)),
        Some(clearing(since, fired_at)),
    ]
}

/// What a step writes: the row, if any.
pub fn written(step: &Step) -> &RuleState {
    step.state.as_ref().expect("the step writes a row")
}

/// The event of a step.
pub fn event_of(step: &Step) -> &NewEvent {
    step.event.as_ref().expect("the step has an event")
}

/// Carries the written row forward and collects events, like the worker does.
#[derive(Default)]
pub struct Sim {
    pub state: Option<RuleState>,
    pub events: Vec<NewEvent>,
}

impl Sim {
    pub fn apply(&mut self, f: impl FnOnce(Option<&RuleState>) -> Step) -> Step {
        let step = f(self.state.as_ref());
        if let Some(s) = &step.state {
            self.state = Some(s.clone());
        }
        if let Some(e) = &step.event {
            self.events.push(e.clone());
        }
        step
    }

    pub fn current(&self) -> &RuleState {
        self.state.as_ref().expect("a row exists")
    }
}

/// A valid threshold rule as the API receives it.
pub fn threshold_input() -> RuleInput {
    RuleInput {
        device: None,
        kind: RuleKind::Threshold,
        metric: Some("pm2_5_mass".into()),
        op: Some(Op::Gt),
        fire_at: Some(35.0),
        clear_at: Some(25.0),
        hold_s: 300,
        title: "PM2.5 высокий".into(),
        priority: Priority::Normal,
        enabled: true,
    }
}

/// A valid offline rule as the API receives it.
pub fn offline_input() -> RuleInput {
    RuleInput {
        kind: RuleKind::Offline,
        metric: None,
        op: None,
        fire_at: None,
        clear_at: None,
        hold_s: 600,
        title: "Датчик молчит".into(),
        ..threshold_input()
    }
}

/// A valid missing rule as the API receives it.
pub fn missing_input() -> RuleInput {
    RuleInput {
        kind: RuleKind::Missing,
        metric: Some("pm2_5_mass".into()),
        title: "Сенсор частиц не отвечает".into(),
        ..offline_input()
    }
}
