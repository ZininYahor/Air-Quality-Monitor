//! OTLP/JSON wire shapes: only the fields the parser reads; serde skips the
//! others. Repeated and message fields are `Option` because protobuf JSON
//! allows `null`.

use std::borrow::Cow;

use serde::Deserialize;

use crate::num::Num;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Request<'a> {
    #[serde(borrow, default)]
    pub(crate) resource_metrics: Option<Vec<ResourceMetrics<'a>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResourceMetrics<'a> {
    #[serde(borrow, default)]
    pub(crate) resource: Option<Resource<'a>>,
    #[serde(borrow, default)]
    pub(crate) scope_metrics: Option<Vec<ScopeMetrics<'a>>>,
}

#[derive(Deserialize)]
pub(crate) struct Resource<'a> {
    #[serde(borrow, default)]
    pub(crate) attributes: Option<Vec<KeyValue<'a>>>,
}

#[derive(Deserialize)]
pub(crate) struct ScopeMetrics<'a> {
    #[serde(borrow, default)]
    pub(crate) metrics: Option<Vec<Metric<'a>>>,
}

#[derive(Deserialize)]
pub(crate) struct Metric<'a> {
    #[serde(borrow, default)]
    pub(crate) name: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    pub(crate) gauge: Option<NumberPoints<'a>>,
    #[serde(borrow, default)]
    pub(crate) sum: Option<NumberPoints<'a>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NumberPoints<'a> {
    #[serde(borrow, default)]
    pub(crate) data_points: Option<Vec<DataPoint<'a>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DataPoint<'a> {
    #[serde(borrow, default)]
    pub(crate) attributes: Option<Vec<KeyValue<'a>>>,
    #[serde(default)]
    pub(crate) as_double: Num,
    #[serde(default)]
    pub(crate) as_int: Num,
    #[serde(default)]
    pub(crate) time_unix_nano: Num,
    #[serde(default)]
    pub(crate) flags: Num,
}

/// `DataPointFlags.FLAG_NO_RECORDED_VALUE`.
const FLAG_NO_RECORDED_VALUE: u64 = 1;

impl DataPoint<'_> {
    /// The finite value of the datapoint, `asDouble` before `asInt`.
    pub(crate) fn value(&self) -> Option<f64> {
        if let Num::UInt(flags) = self.flags {
            if flags & FLAG_NO_RECORDED_VALUE != 0 {
                return None;
            }
        }
        self.as_double
            .as_finite()
            .or_else(|| self.as_int.as_finite())
    }
}

#[derive(Deserialize)]
pub(crate) struct KeyValue<'a> {
    #[serde(borrow, default)]
    pub(crate) key: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    pub(crate) value: Option<AnyValue<'a>>,
}

/// OTLP `AnyValue`; only `stringValue` is read.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AnyValue<'a> {
    #[serde(borrow, default)]
    pub(crate) string_value: Option<Cow<'a, str>>,
}
