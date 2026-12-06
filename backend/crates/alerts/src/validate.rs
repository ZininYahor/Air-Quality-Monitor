//! Checks a rule from `PUT /v1/alerts/rules/{id}` before it is stored.

use aqm_model::{metric_index, Op, RuleInput, RuleKind, METRICS, ONLINE_WINDOW_S};

use crate::{PUSHOVER_TITLE_MAX_CHARS, RESOLVED_SUFFIX};

/// Longest rule title: the "resolved" title appends [`RESOLVED_SUFFIX`] and must
/// still fit Pushover's 250 characters.
pub const RULE_TITLE_MAX_CHARS: usize = PUSHOVER_TITLE_MAX_CHARS - RESOLVED_SUFFIX_CHARS;

/// Character count of [`RESOLVED_SUFFIX`] (": прошло", 8).
const RESOLVED_SUFFIX_CHARS: usize = char_count(RESOLVED_SUFFIX);

/// `str::chars().count()` for a constant: counts the bytes that start a character.
const fn char_count(text: &str) -> usize {
    let bytes = text.as_bytes();
    let (mut i, mut n) = (0, 0);
    while i < bytes.len() {
        if bytes[i] & 0xC0 != 0x80 {
            n += 1;
        }
        i += 1;
    }
    n
}

/// Longest `hold_s` for `threshold` and `offline`: one week.
pub const MAX_HOLD_S: i64 = 7 * 24 * 3600;

/// Longest `hold_s` for `missing`: one hour. While the metric is absent, every
/// 5-minute schedule run reads about `hold_s / 50` sample rows per device; a
/// week would be about 3.5 million rows a day, close to D1's free 5 million,
/// after which every query fails, ingest included.
pub const MAX_MISSING_HOLD_S: i64 = 3600;

/// Shortest `hold_s` for `offline` and `missing`: the device sends every 50 s,
/// so anything below three send intervals would fire between ordinary packets.
pub const MIN_SCHEDULED_HOLD_S: i64 = ONLINE_WINDOW_S;

/// `Ok` when the rule can be stored; otherwise one message, in Russian, that
/// names the field and says what to send instead.
///
/// - `threshold`: `metric`, `op`, `fire_at` required; `clear_at` optional, not
///   above `fire_at` for `gt`, not below it for `lt`; `hold_s` 0 to [`MAX_HOLD_S`].
/// - `offline`: `metric`, `op`, `fire_at`, `clear_at` must be null or absent;
///   `hold_s` [`MIN_SCHEDULED_HOLD_S`] to [`MAX_HOLD_S`].
/// - `missing`: `metric` required; `op`, `fire_at`, `clear_at` must be null or
///   absent; `hold_s` [`MIN_SCHEDULED_HOLD_S`] to [`MAX_MISSING_HOLD_S`].
/// - Every kind: `title` not blank, at most [`RULE_TITLE_MAX_CHARS`] characters,
///   one line; `device`, when given, not blank.
pub fn validate(input: &RuleInput) -> Result<(), String> {
    let kind = input.kind.as_str();
    match input.kind {
        RuleKind::Threshold => {
            check_metric(input)?;
            let op = input.op.ok_or_else(|| {
                "op: для правила threshold нужно направление: \"gt\" — тревога, когда значение \
                 выше fire_at, \"lt\" — когда ниже"
                    .to_owned()
            })?;
            let fire_at = input.fire_at.ok_or_else(|| {
                "fire_at: для правила threshold нужен порог срабатывания".to_owned()
            })?;
            check_finite("fire_at", fire_at)?;
            if let Some(clear_at) = input.clear_at {
                check_finite("clear_at", clear_at)?;
                check_hysteresis(op, fire_at, clear_at)?;
            }
            check_hold(kind, input.hold_s, 0, MAX_HOLD_S)?;
        }
        RuleKind::Offline => {
            forbid(kind, "metric", input.metric.is_some())?;
            forbid_threshold_fields(input)?;
            check_hold(kind, input.hold_s, MIN_SCHEDULED_HOLD_S, MAX_HOLD_S)?;
        }
        RuleKind::Missing => {
            check_metric(input)?;
            forbid_threshold_fields(input)?;
            check_hold(kind, input.hold_s, MIN_SCHEDULED_HOLD_S, MAX_MISSING_HOLD_S)?;
        }
    }
    check_title(&input.title)?;
    if input.device.as_deref().is_some_and(|d| d.trim().is_empty()) {
        return Err(
            "device: пустая строка; чтобы правило касалось всех датчиков, передайте null или \
             уберите поле"
                .to_owned(),
        );
    }
    Ok(())
}

fn check_metric(input: &RuleInput) -> Result<(), String> {
    let kind = input.kind.as_str();
    match input.metric.as_deref() {
        None => Err(format!(
            "metric: для правила {kind} нужна метрика, одна из: {}",
            METRICS.join(", ")
        )),
        Some(name) if metric_index(name).is_none() => Err(format!(
            "metric: неизвестная метрика «{name}»; допустимы: {}",
            METRICS.join(", ")
        )),
        Some(_) => Ok(()),
    }
}

fn check_finite(field: &str, value: f64) -> Result<(), String> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(format!("{field}: нужно конечное число"))
    }
}

/// `clear_at` must sit on the good side of `fire_at` (or equal it), otherwise
/// the rule could be firing and cleared at the same time.
fn check_hysteresis(op: Op, fire_at: f64, clear_at: f64) -> Result<(), String> {
    match op {
        Op::Gt if clear_at > fire_at => Err(format!(
            "clear_at: при op \"gt\" порог возврата не может быть выше fire_at (clear_at {clear_at}, \
             fire_at {fire_at}); тревога снимается, когда значение опускается до clear_at"
        )),
        Op::Lt if clear_at < fire_at => Err(format!(
            "clear_at: при op \"lt\" порог возврата не может быть ниже fire_at (clear_at {clear_at}, \
             fire_at {fire_at}); тревога снимается, когда значение поднимается до clear_at"
        )),
        _ => Ok(()),
    }
}

fn forbid_threshold_fields(input: &RuleInput) -> Result<(), String> {
    let kind = input.kind.as_str();
    forbid(kind, "op", input.op.is_some())?;
    forbid(kind, "fire_at", input.fire_at.is_some())?;
    forbid(kind, "clear_at", input.clear_at.is_some())
}

fn forbid(kind: &str, field: &str, present: bool) -> Result<(), String> {
    if present {
        Err(format!(
            "{field}: не используется в правиле {kind}; уберите поле или передайте null"
        ))
    } else {
        Ok(())
    }
}

/// `hold_s` within `min..=max`, where `max` is [`MAX_HOLD_S`] or
/// [`MAX_MISSING_HOLD_S`].
fn check_hold(kind: &str, hold_s: i64, min: i64, max: i64) -> Result<(), String> {
    if (min..=max).contains(&hold_s) {
        return Ok(());
    }
    let span = if max == MAX_MISSING_HOLD_S {
        "час"
    } else {
        "неделя"
    };
    let mut message =
        format!("hold_s: для правила {kind} от {min} до {max} секунд ({span}), сейчас {hold_s}");
    if min > 0 && hold_s < min && hold_s >= 0 {
        message.push_str(
            "; датчик шлёт пакет раз в 50 секунд, и меньшая задержка срабатывала бы между \
             обычными пакетами",
        );
    }
    if max == MAX_MISSING_HOLD_S && hold_s > max {
        message.push_str(
            "; пока метрики нет, расписание каждые 5 минут перечитывает пакеты за весь hold_s, \
             и при большей задержке чтения из базы превысили бы дневной лимит D1",
        );
    }
    Err(message)
}

fn check_title(title: &str) -> Result<(), String> {
    if title.trim().is_empty() {
        return Err("title: нужен заголовок уведомления, например «PM2.5 высокий»".to_owned());
    }
    if title.chars().any(char::is_control) {
        return Err(
            "title: заголовок должен быть одной строкой, без переводов строки и табуляции"
                .to_owned(),
        );
    }
    let chars = title.chars().count();
    if chars > RULE_TITLE_MAX_CHARS {
        return Err(format!(
            "title: не длиннее {RULE_TITLE_MAX_CHARS} символов, сейчас {chars}: к заголовку \
             добавляется «{RESOLVED_SUFFIX}», а Pushover принимает до {PUSHOVER_TITLE_MAX_CHARS}"
        ));
    }
    Ok(())
}
