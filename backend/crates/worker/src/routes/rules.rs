//! Management routes for alert rules and the test notification (design: "API",
//! "Уведомления"). Admin auth (`ADMIN_TOKEN`) is already checked by the router,
//! and `{id}` is already parsed: a positive integer.
//!
//! `PUT` replaces the whole rule: every field comes from the body, absent
//! optional fields become `null` (or their default), `updated_at` is the server
//! time. 201 when the id was new, 200 when a rule was replaced.
//!
//! State of a changed rule (required by the alert engine, `aqm_alerts`): when a
//! rule is disabled, or its `kind`, `metric` or device changes, its
//! `alert_state` rows are deleted in the same transaction as the write, and no
//! event is sent; any other edit keeps the state. `DELETE` removes the rule and
//! its state; its events stay in the journal.
//!
//! Errors: a body that is not a JSON object of the rule's shape is 400
//! `bad_request`; a body of the right shape that breaks a rule constraint, or
//! names an unknown device, is 400 `invalid_rule` with a Russian message that
//! starts with the field name; an unknown id on `DELETE` is 404
//! `rule_not_found`; D1 errors are 503 `database_unavailable`.

use aqm_model::{
    Priority, PushoverMessage, Rule, RuleInput, RuleJson, RulesResponse, SendOutcome, TestResponse,
};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::Value;
use worker::{console_log, console_warn, Context, D1Database, D1Result, Env, Request, Response};

use crate::db::{self, IdRow, RULE_COLUMNS};
use crate::error::{json, ApiError, ApiResult};
use crate::pushover;

/// Largest body of `PUT /v1/alerts/rules/{id}`. A rule is a few hundred bytes;
/// the longest title (242 characters, up to 4 bytes each) fits many times.
pub const MAX_RULE_BODY_BYTES: usize = 4 * 1024;

/// Largest rule id: ids are bound as JS numbers ([`db::int`]), exact up to 2^53 - 1.
pub const MAX_RULE_ID: i64 = (1 << 53) - 1;

/// Maximum number of alert rules allowed in `alert_rules` (bounds D1 reads on
/// ingest and every 5-minute cron run).
pub const MAX_RULES: i64 = 50;

#[derive(Deserialize)]
struct CountRow {
    count: i64,
}

/// Fields of a rule body: the [`RuleInput`] fields, plus `id` and `updated_at`
/// so that a rule from `GET` can be sent back as it is (`id` must match the
/// path, `updated_at` is ignored). Any other field is refused, so a misspelt
/// optional field does not silently become `null`.
pub const BODY_FIELDS: [&str; 12] = [
    "device",
    "kind",
    "metric",
    "op",
    "fire_at",
    "clear_at",
    "hold_s",
    "title",
    "priority",
    "enabled",
    "id",
    "updated_at",
];

/// `GET /v1/alerts/rules` → [`aqm_model::RulesResponse`], ordered by id.
pub async fn list(_req: Request, env: Env, _ctx: &Context) -> ApiResult {
    let db = db::database(&env)?;
    // One indexed device lookup per rule; both tables hold a handful of rows.
    let sql = format!(
        "SELECT {RULE_COLUMNS}, \
                (SELECT device_key FROM devices WHERE devices.id = alert_rules.device_id) AS device_key \
         FROM alert_rules ORDER BY id"
    );
    let result = db
        .prepare(sql)
        .all()
        .await
        .map_err(ApiError::database_unavailable)?;

    let rows = db::rules_with_device_keys(&result).map_err(ApiError::internal)?;
    let rules = rows
        .into_iter()
        .map(|(rule, key)| rule_json(rule, key))
        .collect::<Result<Vec<_>, _>>()
        .map_err(ApiError::internal)?;
    json(200, &RulesResponse { rules })
}

/// `PUT /v1/alerts/rules/{id}`: body [`aqm_model::RuleInput`] → the stored
/// [`aqm_model::RuleJson`]; 201 if created, 200 if replaced.
pub async fn put(mut req: Request, env: Env, _ctx: &Context, id: i64) -> ApiResult {
    check_id(id)?;
    let body = read_body(&mut req, MAX_RULE_BODY_BYTES).await?;
    let input = parse_rule(&body, id)?;
    let db = db::database(&env)?;

    // The current rule, total rule count, and optional device id, in one round trip.
    let mut lookups = vec![
        db.prepare(format!(
            "SELECT {RULE_COLUMNS} FROM alert_rules WHERE id = ?1"
        ))
        .bind(&[db::int(id)])
        .map_err(ApiError::internal)?,
        db.prepare("SELECT COUNT(*) AS count FROM alert_rules"),
    ];
    if let Some(key) = input.device.as_deref() {
        lookups.push(
            db.prepare("SELECT id FROM devices WHERE device_key = ?1")
                .bind(&[db::text(key)])
                .map_err(ApiError::internal)?,
        );
    }
    let found = db
        .batch(lookups)
        .await
        .map_err(ApiError::database_unavailable)?;
    let old = match found.first() {
        Some(result) => db::rules(result)
            .map_err(ApiError::internal)?
            .into_iter()
            .next(),
        None => return Err(ApiError::internal("batch returned no results")),
    };
    let rule_count = match found.get(1) {
        Some(result) => first::<CountRow>(result)?.map(|row| row.count).unwrap_or(0),
        None => return Err(ApiError::internal("batch returned no count result")),
    };
    if old.is_none() && rule_count >= MAX_RULES {
        return Err(ApiError::bad_request(format!(
            "rule limit reached (max {MAX_RULES})"
        )));
    }
    let device_id = match input.device.as_deref() {
        None => None,
        Some(key) => {
            let row = match found.get(2) {
                Some(result) => first::<IdRow>(result)?,
                None => return Err(ApiError::internal("batch returned no device result")),
            };
            match row {
                Some(row) => Some(row.id),
                None => return Err(unknown_device(key)),
            }
        }
    };

    let reset = old
        .as_ref()
        .is_some_and(|old| needs_state_reset(old, &input, device_id));
    let mut writes = Vec::with_capacity(2);
    if reset {
        writes.push(delete_state(&db, id)?);
    }
    writes.push(upsert(&db, id, &input, device_id, db::now_s())?);
    let written = db
        .batch(writes)
        .await
        .map_err(ApiError::database_unavailable)?;

    let stored = written
        .last()
        .map(db::rules)
        .transpose()
        .map_err(ApiError::internal)?
        .and_then(|rules| rules.into_iter().next())
        .ok_or_else(|| ApiError::internal("upsert returned no row"))?;
    let rule = rule_json(stored, input.device).map_err(ApiError::internal)?;
    let created = old.is_none();
    console_log!(
        "rule {id} {}{}",
        if created { "created" } else { "replaced" },
        if reset { ", state reset" } else { "" }
    );
    json(if created { 201 } else { 200 }, &rule)
}

/// `DELETE /v1/alerts/rules/{id}`: the rule and its `alert_state` rows, in one
/// transaction; `alert_events` keep their rows. 204 on success.
pub async fn delete(_req: Request, env: Env, _ctx: &Context, id: i64) -> ApiResult {
    check_id(id)?;
    let db = db::database(&env)?;
    // State first: `alert_state.rule_id` references the rule.
    let statements = vec![
        delete_state(&db, id)?,
        db.prepare("DELETE FROM alert_rules WHERE id = ?1 RETURNING id")
            .bind(&[db::int(id)])
            .map_err(ApiError::internal)?,
    ];
    let results = db
        .batch(statements)
        .await
        .map_err(ApiError::database_unavailable)?;
    let deleted = match results.get(1) {
        Some(result) => first::<IdRow>(result)?.is_some(),
        None => return Err(ApiError::internal("batch returned no delete result")),
    };
    if !deleted {
        return Err(rule_not_found(id));
    }
    console_log!("rule {id} deleted");
    Ok(Response::empty()
        .map_err(ApiError::internal)?
        .with_status(204))
}

/// `POST /v1/alerts/test` → [`aqm_model::TestResponse`]: one notification
/// through `crate::pushover::send`, no `alert_events` row. The request body is
/// ignored.
///
/// Always 200 when the attempt was made: the body says what Pushover answered
/// (`accepted: false` with its status and error text when it refused, failed
/// or the keys are not set). Error statuses stay reserved for faults of this
/// API, which answer in the single error format.
pub async fn test(_req: Request, env: Env, _ctx: &Context) -> ApiResult {
    let outcome = pushover::send(&env, &test_message(db::now_s())).await;
    match &outcome {
        SendOutcome::Accepted => console_log!("test notification: accepted by Pushover"),
        SendOutcome::Refused { status, reason } => {
            console_warn!("test notification: refused (status {status:?}): {reason}")
        }
        SendOutcome::Failed { status, reason } => {
            console_warn!("test notification: failed (status {status:?}): {reason}")
        }
    }
    json(200, &test_response(&outcome))
}

// ---------------------------------------------------------------------------
// D1
// ---------------------------------------------------------------------------

fn first<T: for<'de> Deserialize<'de>>(result: &D1Result) -> Result<Option<T>, ApiError> {
    Ok(result
        .results::<T>()
        .map_err(ApiError::internal)?
        .into_iter()
        .next())
}

fn delete_state(db: &D1Database, id: i64) -> Result<worker::D1PreparedStatement, ApiError> {
    db.prepare("DELETE FROM alert_state WHERE rule_id = ?1")
        .bind(&[db::int(id)])
        .map_err(ApiError::internal)
}

/// Insert or replace every column of rule `id`; returns the stored row. An
/// upsert, not `INSERT OR REPLACE`: the row is updated in place, so the
/// `alert_state` rows that reference it stay valid.
fn upsert(
    db: &D1Database,
    id: i64,
    input: &RuleInput,
    device_id: Option<i64>,
    now: i64,
) -> Result<worker::D1PreparedStatement, ApiError> {
    let sql = format!(
        "INSERT INTO alert_rules \
           (id, device_id, kind, metric, op, fire_at, clear_at, hold_s, title, priority, enabled, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
         ON CONFLICT (id) DO UPDATE SET \
           device_id = excluded.device_id, kind = excluded.kind, metric = excluded.metric, \
           op = excluded.op, fire_at = excluded.fire_at, clear_at = excluded.clear_at, \
           hold_s = excluded.hold_s, title = excluded.title, priority = excluded.priority, \
           enabled = excluded.enabled, updated_at = excluded.updated_at \
         RETURNING {RULE_COLUMNS}"
    );
    db.prepare(sql)
        .bind(&[
            db::int(id),
            db::opt_int(device_id),
            db::text(input.kind.as_str()),
            db::opt_text(input.metric.as_deref()),
            db::opt_text(input.op.map(|op| op.as_str())),
            db::opt_real(input.fire_at),
            db::opt_real(input.clear_at),
            db::int(input.hold_s),
            db::text(&input.title),
            db::text(input.priority.as_str()),
            db::int(i64::from(input.enabled)),
            db::int(now),
        ])
        .map_err(ApiError::internal)
}

/// The request body, refused with 413 once it exceeds `limit` bytes (by its
/// `Content-Length`, or while reading a body sent without one). No body reads
/// as empty.
async fn read_body(req: &mut Request, limit: usize) -> Result<Vec<u8>, ApiError> {
    let declared = req.headers().get("Content-Length").ok().flatten();
    if declared
        .and_then(|len| len.trim().parse::<u64>().ok())
        .is_some_and(|len| len > limit as u64)
    {
        return Err(body_too_large(limit));
    }
    let Ok(mut stream) = req.stream() else {
        return Ok(Vec::new());
    };
    let mut body = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk =
            chunk.map_err(|err| ApiError::bad_request(format!("cannot read the body: {err}")))?;
        if body.len() + chunk.len() > limit {
            return Err(body_too_large(limit));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

fn body_too_large(limit: usize) -> ApiError {
    ApiError::new(
        413,
        "payload_too_large",
        format!("rule body is larger than {limit} bytes"),
    )
}

fn rule_not_found(id: i64) -> ApiError {
    ApiError::new(404, "rule_not_found", format!("no rule with id {id}"))
}

fn unknown_device(key: &str) -> ApiError {
    ApiError::invalid_rule(format!(
        "device: датчик «{key}» не найден, он ещё не присылал данных; чтобы правило касалось \
         всех датчиков, передайте null или уберите поле"
    ))
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

/// 400 for an id above [`MAX_RULE_ID`] (the router has already refused
/// anything that is not a positive integer).
pub fn check_id(id: i64) -> Result<(), ApiError> {
    if id > MAX_RULE_ID {
        Err(ApiError::bad_request(format!(
            "rule id must be at most {MAX_RULE_ID}"
        )))
    } else {
        Ok(())
    }
}

/// A `PUT` body: a JSON object with only [`BODY_FIELDS`], of the
/// [`RuleInput`] shape (else 400 `bad_request`), whose `id`, if present, is
/// `path_id` (else 400 `bad_request`), and that passes
/// [`aqm_alerts::validate`] (else 400 `invalid_rule` with its message).
pub fn parse_rule(body: &[u8], path_id: i64) -> Result<RuleInput, ApiError> {
    let value: Value = serde_json::from_slice(body)
        .map_err(|err| ApiError::bad_request(format!("body is not valid JSON: {err}")))?;
    let Value::Object(fields) = &value else {
        return Err(ApiError::bad_request("body must be a JSON object"));
    };
    if let Some(name) = fields
        .keys()
        .find(|name| !BODY_FIELDS.contains(&name.as_str()))
    {
        return Err(ApiError::bad_request(format!(
            "unknown field `{name}`; known fields: {}",
            BODY_FIELDS.join(", ")
        )));
    }
    if let Some(body_id) = fields.get("id") {
        if body_id.as_i64() != Some(path_id) {
            return Err(ApiError::bad_request(format!(
                "id in the body ({body_id}) differs from the id in the path ({path_id})"
            )));
        }
    }
    let input: RuleInput = serde_json::from_value(value)
        .map_err(|err| ApiError::bad_request(format!("body: {err}")))?;
    aqm_alerts::validate(&input).map_err(ApiError::invalid_rule)?;
    Ok(input)
}

/// Whether a `PUT` that turns `old` into `new` (with `new.device` resolved to
/// `new_device_id`) must delete the rule's `alert_state` rows: the rule is
/// disabled, or it watches something else now (kind, metric, op, device).
/// Thresholds, `hold_s`, title and priority keep the state.
pub fn needs_state_reset(old: &Rule, new: &RuleInput, new_device_id: Option<i64>) -> bool {
    !new.enabled
        || old.kind != new.kind
        || old.metric != new.metric
        || old.op != new.op
        || old.device_id != new_device_id
}

/// A stored rule as the API shows it. `device_key` is the key of
/// `rule.device_id`; `Err` if the rule names a device whose key is missing.
pub fn rule_json(rule: Rule, device_key: Option<String>) -> Result<RuleJson, String> {
    if rule.device_id.is_some() && device_key.is_none() {
        return Err(format!(
            "rule {} refers to device {:?}, which has no row",
            rule.id, rule.device_id
        ));
    }
    Ok(RuleJson {
        id: rule.id,
        body: RuleInput {
            device: rule.device_id.and(device_key),
            kind: rule.kind,
            metric: rule.metric,
            op: rule.op,
            fire_at: rule.fire_at,
            clear_at: rule.clear_at,
            hold_s: rule.hold_s,
            title: rule.title,
            priority: rule.priority,
            enabled: rule.enabled,
        },
        updated_at: rule.updated_at,
    })
}

/// The test notification: normal loudness, so it arrives like a real alert.
pub fn test_message(now: i64) -> PushoverMessage {
    PushoverMessage {
        title: "Проверка уведомлений".to_owned(),
        message: "Это тестовое уведомление от датчика воздуха. Если вы его видите, \
                  уведомления о тревогах будут приходить сюда же."
            .to_owned(),
        priority: Priority::Normal.pushover(),
        timestamp: now,
    }
}

/// What the test answer says about one send.
pub fn test_response(outcome: &SendOutcome) -> TestResponse {
    match outcome {
        SendOutcome::Accepted => TestResponse {
            accepted: true,
            status: Some(200),
            error: None,
        },
        SendOutcome::Refused { status, reason } | SendOutcome::Failed { status, reason } => {
            TestResponse {
                accepted: false,
                status: *status,
                error: Some(reason.clone()),
            }
        }
    }
}
