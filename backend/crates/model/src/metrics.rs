//! Metric catalogue: column names, display units and index lookup.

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
