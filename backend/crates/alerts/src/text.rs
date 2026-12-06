//! Russian notification text: numbers with units, durations, length limits.
//!
//! Only called on a transition, never on the path where nothing changes.

use aqm_model::{metric_index, METRIC_COUNT, METRIC_UNITS};

/// Decimal places shown for each metric, same order as `aqm_model::METRICS`.
/// Counters (status flags, rpm, dBm, bytes, hours) are whole numbers;
/// the particle size needs two places (0,52 µm); everything else one.
const METRIC_DECIMALS: [usize; METRIC_COUNT] = [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 0, 0, 0, 0, 0];

/// Decimal places when the metric is unknown.
const FALLBACK_DECIMALS: usize = 2;

/// `48,2 µg/m³`: the value with a decimal comma, followed by the metric's unit
/// when it has one.
pub(crate) fn value_with_unit(metric: Option<&str>, value: f64) -> String {
    let index = metric.and_then(metric_index);
    let decimals = index.map_or(FALLBACK_DECIMALS, |i| METRIC_DECIMALS[i]);
    let mut text = number(value, decimals);
    if let Some(unit) = index.map(|i| METRIC_UNITS[i]).filter(|u| !u.is_empty()) {
        text.push(' ');
        text.push_str(unit);
    }
    text
}

/// A number rounded to `decimals` places, with a decimal comma.
pub(crate) fn number(value: f64, decimals: usize) -> String {
    let mut text = format!("{value:.decimals$}");
    // -0.04 rounds to "-0.0"; a minus in front of a zero reads as a real value.
    if text.starts_with('-') && text[1..].bytes().all(|b| b == b'0' || b == b'.') {
        text.remove(0);
    }
    if let Some(dot) = text.find('.') {
        text.replace_range(dot..=dot, ",");
    }
    text
}

/// Accusative forms for 1, for 2–4 and for 5–20, as in «держится 1 минуту /
/// 2 минуты / 5 минут» and «12 минут назад».
const MINUTES: [&str; 3] = ["минуту", "минуты", "минут"];
const HOURS: [&str; 3] = ["час", "часа", "часов"];
const DAYS: [&str; 3] = ["день", "дня", "дней"];

/// A duration as a person says it, rounded down: «меньше минуты», «42 минуты»,
/// «1 час 5 минут», «2 часа», «3 дня 4 часа». Negative counts as zero.
pub(crate) fn duration(seconds: i64) -> String {
    if seconds < 60 {
        return "меньше минуты".to_owned();
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return count(minutes, MINUTES);
    }
    let (hours, minutes) = (minutes / 60, minutes % 60);
    if hours < 24 {
        return count_pair(hours, HOURS, minutes, MINUTES);
    }
    count_pair(hours / 24, DAYS, hours % 24, HOURS)
}

fn count(n: i64, forms: [&str; 3]) -> String {
    format!("{n} {}", forms[plural_form(n)])
}

/// «1 час 5 минут»; the second part is left out when it is zero.
fn count_pair(n: i64, forms: [&str; 3], rest: i64, rest_forms: [&str; 3]) -> String {
    let mut text = count(n, forms);
    if rest > 0 {
        text.push(' ');
        text.push_str(&count(rest, rest_forms));
    }
    text
}

/// Index into a `[one, few, many]` table by the Russian plural rule.
pub(crate) fn plural_form(n: i64) -> usize {
    let n = n.unsigned_abs();
    match (n % 10, n % 100) {
        (_, 11..=14) => 2,
        (1, _) => 0,
        (2..=4, _) => 1,
        _ => 2,
    }
}

/// At most `max` characters (Unicode scalar values, never a split character).
/// A cut text ends with "…", which counts toward `max`.
pub(crate) fn truncate_chars(text: &str, max: usize) -> String {
    if text.char_indices().nth(max).is_none() {
        return text.to_owned();
    }
    let keep = max.saturating_sub(1);
    let cut = text.char_indices().nth(keep).map_or(text.len(), |(i, _)| i);
    let mut out = String::with_capacity(cut + '…'.len_utf8());
    out.push_str(&text[..cut]);
    out.push('…');
    out
}
