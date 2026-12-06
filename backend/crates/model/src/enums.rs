//! Text enums: stored as lowercase text in D1, same spelling in JSON.

use serde::{Deserialize, Serialize};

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
