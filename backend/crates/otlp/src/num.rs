//! Numbers in OTLP/JSON: 64-bit integers are written as decimal strings,
//! doubles as JSON numbers, and some senders write either way. Any JSON value
//! is accepted here; what is not a number becomes [`Num::Absent`] instead of
//! failing the whole body.

use std::fmt;

use serde::de::{self, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Num {
    #[default]
    Absent,
    UInt(u64),
    Int(i64),
    Float(f64),
}

impl Num {
    pub(crate) fn from_text(text: &str) -> Num {
        let text = text.trim();
        if let Ok(n) = text.parse::<u64>() {
            Num::UInt(n)
        } else if let Ok(n) = text.parse::<i64>() {
            Num::Int(n)
        } else if let Ok(f) = text.parse::<f64>() {
            Num::Float(f)
        } else {
            Num::Absent
        }
    }

    pub(crate) fn as_finite(self) -> Option<f64> {
        let value = match self {
            Num::Absent => return None,
            Num::UInt(n) => n as f64,
            Num::Int(n) => n as f64,
            Num::Float(f) => f,
        };
        value.is_finite().then_some(value)
    }

    /// A non-zero Unix time in nanoseconds; integers only, so no precision is
    /// lost before the division to seconds. Zero means "unset" in OTLP.
    pub(crate) fn as_unix_nanos(self) -> Option<u64> {
        match self {
            Num::UInt(n) if n > 0 => Some(n),
            // A whole-number float (a sender that wrote 1.7e18): exact enough
            // for seconds. `as` saturates, so no overflow.
            Num::Float(f) if f.is_finite() && f >= 1.0 => Some(f as u64),
            _ => None,
        }
    }
}

impl<'de> Deserialize<'de> for Num {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(NumVisitor)
    }
}

struct NumVisitor;

impl<'de> Visitor<'de> for NumVisitor {
    type Value = Num;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a number, a numeric string or null")
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Num, E> {
        Ok(Num::UInt(v))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Num, E> {
        Ok(if v >= 0 {
            Num::UInt(v as u64)
        } else {
            Num::Int(v)
        })
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Num, E> {
        Ok(Num::Float(v))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Num, E> {
        Ok(Num::from_text(v))
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Num, E> {
        Ok(Num::Absent)
    }

    fn visit_unit<E: de::Error>(self) -> Result<Num, E> {
        Ok(Num::Absent)
    }

    fn visit_none<E: de::Error>(self) -> Result<Num, E> {
        Ok(Num::Absent)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Num, D::Error> {
        deserializer.deserialize_any(NumVisitor)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Num, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(Num::Absent)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Num, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(Num::Absent)
    }
}
