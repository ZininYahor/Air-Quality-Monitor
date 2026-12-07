//! Sends one stored `alert_events` row and records what happened on that row
//! (design: "Отправка и повтор"). The only sender of stored events: the ingest
//! path (its new events, right after the answer) and the schedule (retries and
//! its own new events) both call [`deliver`].
//!
//! | Step       | Row update                                                    |
//! |------------|---------------------------------------------------------------|
//! | claim      | `attempts + 1`, only if `attempts` is as the caller expects   |
//! |            | and the row is neither accepted nor refused ([`CLAIM_SQL`])   |
//! | `Accepted` | `sent_at = now` ([`RECORD_SQL`])                              |
//! | `Refused`  | `send_error = reason` (final)                                 |
//! | `Failed`   | nothing more; the schedule retries within an hour             |
//!
//! Nothing is sent unless the claim changed the row, so of two senders that
//! expect the same `attempts` only one sends. The ingest path expects
//! [`NEW_EVENT_ATTEMPTS`] for the row it has just inserted; the schedule
//! expects what it read.
//!
//! Known gap: a sender that reads the row after another one claimed it, but
//! before that one recorded its outcome, expects the new `attempts` and sends
//! the message again. There is no in-flight marker to stop it. The schedule
//! keeps clear of the ingest path's sends by event age (`cron::FRESH_GRACE_S`),
//! but that age counts from the sample time: an event of a sample that reaches
//! the Worker later than that can be read by a schedule run while the ingest
//! path is still sending it.

use aqm_model::{NewEvent, SendOutcome};
use worker::{console_error, console_log, console_warn, Env};

use crate::db::{self, D1Database, IdRow, Tally};
use crate::pushover;

/// `attempts` of an `alert_events` row nobody has tried to send yet (the
/// column's default).
pub const NEW_EVENT_ATTEMPTS: i64 = 0;

/// Seconds a delivery claim lease lasts before another sender may take over
/// an abandoned in-flight send (6× `pushover::TIMEOUT_MS`).
pub const CLAIM_LEASE_S: i64 = 60;

/// `?1` id, `?2` the `attempts` the caller expects, `?3` server `now`,
/// `?4` lease cutoff (`now - CLAIM_LEASE_S`). Counts the attempt, stamps
/// `claimed_at`, and takes the row unless another sender holds a fresh lease,
/// changed `attempts`, or settled the row.
pub const CLAIM_SQL: &str = "UPDATE alert_events SET attempts = attempts + 1, claimed_at = ?3 \
     WHERE id = ?1 AND attempts = ?2 AND sent_at IS NULL AND send_error IS NULL \
       AND (claimed_at IS NULL OR claimed_at <= ?4) \
     RETURNING id";

/// `?1` id, `?2` `sent_at`, `?3` `send_error` (NULL = leave as is). Always
/// clears `claimed_at` so a failed send releases the in-flight lease cleanly.
pub const RECORD_SQL: &str = "UPDATE alert_events \
     SET sent_at = COALESCE(?2, sent_at), send_error = COALESCE(?3, send_error), \
         claimed_at = NULL \
     WHERE id = ?1";

/// What one [`deliver`] call did.
#[derive(Clone, Debug, PartialEq)]
pub enum Delivery {
    /// The claim did not take the row: another sender has it, or it is
    /// already accepted or refused. Nothing was sent.
    Skipped,
    /// This call took the row and sent it; Pushover's answer.
    Sent(SendOutcome),
}

/// Claims event `id` (expecting `attempts` on its row), sends it through
/// Pushover and records the outcome. Every D1 query is counted in `tally`,
/// failed ones too.
///
/// `Err` if the claim failed (nothing was sent) or the outcome could not be
/// recorded (the message may have gone out). Both are logged here.
pub async fn deliver(
    env: &Env,
    db: &D1Database,
    id: i64,
    attempts: i64,
    event: &NewEvent,
    tally: &mut Tally,
) -> worker::Result<Delivery> {
    let claim_now = db::now_s();
    let claim = db.prepare(CLAIM_SQL).bind(&[
        db::int(id),
        db::int(attempts),
        db::int(claim_now),
        db::int(claim_now.saturating_sub(CLAIM_LEASE_S)),
    ])?;
    tally.query();
    let claimed = match claim.all().await {
        Ok(result) => result,
        Err(err) => {
            console_error!("alert event {id}: not claimed, not sent: {err}");
            return Err(err);
        }
    };
    tally.add(&claimed);
    let taken: Vec<IdRow> = claimed.results()?;
    if !taken.iter().any(|row| row.id == id) {
        console_log!("alert event {id}: taken by another run or already settled; skipped");
        return Ok(Delivery::Skipped);
    }

    let message = aqm_alerts::pushover_message(event);
    let outcome = pushover::send(env, &message).await;
    let (sent_at, send_error) = row_update(&outcome, db::now_s());
    match &outcome {
        SendOutcome::Accepted => console_log!("alert event {id}: accepted by Pushover"),
        SendOutcome::Refused { .. } => console_warn!(
            "alert event {id}: refused, no retry: {}",
            send_error.as_deref().unwrap_or("")
        ),
        SendOutcome::Failed { status, reason } => {
            console_warn!("alert event {id}: failed (status {status:?}), will retry: {reason}")
        }
    }

    // Always clear the in-flight claim lease once Pushover has answered (or
    // timed out), and store `sent_at` / `send_error` when settled.
    let record = db.prepare(RECORD_SQL).bind(&[
        db::int(id),
        db::opt_int(sent_at),
        db::opt_text(send_error.as_deref()),
    ])?;
    tally.query();
    match record.run().await {
        Ok(result) => tally.add(&result),
        Err(err) => {
            console_error!("alert event {id}: outcome not recorded: {err}");
            return Err(err);
        }
    }
    Ok(Delivery::Sent(outcome))
}

/// The values for `sent_at` and `send_error` after a send (`None` = leave the
/// column as is). `(None, None)` means no record query at all.
pub fn row_update(outcome: &SendOutcome, now: i64) -> (Option<i64>, Option<String>) {
    match outcome {
        SendOutcome::Accepted => (Some(now), None),
        SendOutcome::Refused { status, reason } => (None, Some(send_error(*status, reason))),
        SendOutcome::Failed { .. } => (None, None),
    }
}

/// Text stored in `send_error`: the reason, prefixed with the HTTP status if
/// there was one.
pub fn send_error(status: Option<u16>, reason: &str) -> String {
    match status {
        Some(status) => format!("HTTP {status}: {reason}"),
        None => reason.to_string(),
    }
}
