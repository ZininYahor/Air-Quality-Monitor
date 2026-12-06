//! Native tests for the pure part of `notify`: the claim and record SQL,
//! `NEW_EVENT_ATTEMPTS`, `row_update` and `send_error`. `deliver` itself needs
//! D1 and Pushover and is covered by the local end-to-end runs.

use aqm_model::SendOutcome;
use aqm_worker::notify::{
    row_update, send_error, Delivery, CLAIM_SQL, NEW_EVENT_ATTEMPTS, RECORD_SQL,
};

const MIGRATION: &str = include_str!("../../../migrations/0001_init.sql");
const MIGRATION_LEASE: &str =
    include_str!("../../../migrations/0003_alert_events_indexes_and_lease.sql");

/// The SQL with every run of whitespace turned into one space.
fn flat(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The numbered placeholders (`?1`, `?2`, ...) in the SQL, sorted, each once.
fn placeholders(sql: &str) -> Vec<u32> {
    let mut found: Vec<u32> = sql
        .split('?')
        .skip(1)
        .filter_map(|rest| {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        })
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

/// The `WHERE` conditions of a single-table statement, split at `AND`.
fn conditions(sql: &str) -> Vec<String> {
    let flat = flat(sql);
    let (_, rest) = flat.split_once(" WHERE ").expect("a WHERE clause");
    let rest = rest.split(" RETURNING ").next().unwrap_or(rest);
    rest.split(" AND ").map(str::to_owned).collect()
}

// ---------------------------------------------------------------------------
// Claim
// ---------------------------------------------------------------------------

#[test]
fn claim_counts_the_attempt_and_returns_the_id() {
    let sql = flat(CLAIM_SQL);
    assert!(
        sql.starts_with("UPDATE alert_events SET attempts = attempts + 1, claimed_at = ?3 WHERE "),
        "{sql}"
    );
    assert!(sql.ends_with(" RETURNING id"), "{sql}");
}

#[test]
fn claim_takes_only_an_unsettled_row_with_the_expected_attempts() {
    let mut found = conditions(CLAIM_SQL);
    found.sort();
    let mut expected = vec![
        "id = ?1",
        "attempts = ?2",
        "sent_at IS NULL",
        "send_error IS NULL",
        "(claimed_at IS NULL OR claimed_at <= ?4)",
    ];
    expected.sort_unstable();
    assert_eq!(found, expected);
}

#[test]
fn claim_binds_the_id_and_the_expected_attempts() {
    assert_eq!(placeholders(CLAIM_SQL), vec![1, 2, 3, 4]);
}

#[test]
fn a_new_event_has_not_been_tried() {
    assert_eq!(NEW_EVENT_ATTEMPTS, 0);
    // The column default the ingest path relies on when it expects 0.
    assert!(
        flat(MIGRATION).contains("attempts INTEGER NOT NULL DEFAULT 0,"),
        "alert_events.attempts must default to 0"
    );
}

// ---------------------------------------------------------------------------
// Record
// ---------------------------------------------------------------------------

#[test]
fn record_does_not_count_the_attempt_again() {
    assert!(!RECORD_SQL.contains("attempts"), "{RECORD_SQL}");
}

#[test]
fn record_keeps_columns_it_is_given_null_for() {
    let sql = flat(RECORD_SQL);
    assert!(
        sql.starts_with(
            "UPDATE alert_events SET sent_at = COALESCE(?2, sent_at), \
             send_error = COALESCE(?3, send_error), claimed_at = NULL WHERE "
        ),
        "{sql}"
    );
    assert_eq!(conditions(RECORD_SQL), vec!["id = ?1"]);
    assert_eq!(placeholders(RECORD_SQL), vec![1, 2, 3]);
}

#[test]
fn claim_and_record_name_only_columns_of_alert_events() {
    let table = flat(MIGRATION);
    let table = table
        .split_once("CREATE TABLE alert_events (")
        .and_then(|(_, rest)| rest.split_once(");"))
        .map(|(columns, _)| columns.to_owned())
        .expect("alert_events in the migration");
    for column in ["id", "attempts", "sent_at", "send_error"] {
        assert!(table.contains(&format!("{column} ")), "{column}");
    }
    assert!(
        flat(MIGRATION_LEASE).contains("ALTER TABLE alert_events ADD COLUMN claimed_at INTEGER;"),
        "claimed_at must be added in migration 0003"
    );
    for sql in [CLAIM_SQL, RECORD_SQL] {
        assert!(flat(sql).starts_with("UPDATE alert_events SET "), "{sql}");
    }
}

// ---------------------------------------------------------------------------
// Delivery
// ---------------------------------------------------------------------------

#[test]
fn a_skipped_row_is_told_apart_from_every_send_outcome() {
    let sent = [
        SendOutcome::Accepted,
        SendOutcome::Refused {
            status: Some(400),
            reason: "r".to_string(),
        },
        SendOutcome::Failed {
            status: None,
            reason: "r".to_string(),
        },
    ];
    for outcome in sent {
        assert_ne!(Delivery::Skipped, Delivery::Sent(outcome));
    }
}

// ---------------------------------------------------------------------------
// Row update after a send
// ---------------------------------------------------------------------------

const NOW: i64 = 1_700_000_000;

#[test]
fn accepted_sets_sent_at_and_leaves_send_error() {
    assert_eq!(row_update(&SendOutcome::Accepted, NOW), (Some(NOW), None));
    assert_eq!(row_update(&SendOutcome::Accepted, 0), (Some(0), None));
    assert_eq!(
        row_update(&SendOutcome::Accepted, i64::MAX),
        (Some(i64::MAX), None)
    );
}

#[test]
fn refused_with_a_status_stores_it_in_send_error() {
    let outcome = SendOutcome::Refused {
        status: Some(400),
        reason: "user identifier is invalid".to_string(),
    };
    assert_eq!(
        row_update(&outcome, NOW),
        (
            None,
            Some("HTTP 400: user identifier is invalid".to_string())
        )
    );

    let outcome = SendOutcome::Refused {
        status: Some(429),
        reason: "empty answer".to_string(),
    };
    assert_eq!(
        row_update(&outcome, NOW),
        (None, Some("HTTP 429: empty answer".to_string()))
    );
}

#[test]
fn refused_without_a_status_stores_the_bare_reason() {
    let reason = "not sent: PUSHOVER_TOKEN, PUSHOVER_USER and PUSHOVER_URL must all be set";
    let outcome = SendOutcome::Refused {
        status: None,
        reason: reason.to_string(),
    };
    assert_eq!(row_update(&outcome, NOW), (None, Some(reason.to_string())));
}

#[test]
fn failed_leaves_both_columns_alone() {
    for outcome in [
        SendOutcome::Failed {
            status: Some(503),
            reason: "unavailable".to_string(),
        },
        SendOutcome::Failed {
            status: None,
            reason: "no answer within 10000 ms".to_string(),
        },
        SendOutcome::Failed {
            status: Some(302),
            reason: "unexpected HTTP status 302".to_string(),
        },
    ] {
        assert_eq!(row_update(&outcome, NOW), (None, None), "{outcome:?}");
    }
}

#[test]
fn the_clock_does_not_leak_into_refused_or_failed() {
    let refused = SendOutcome::Refused {
        status: Some(400),
        reason: "r".to_string(),
    };
    assert_eq!(row_update(&refused, 1), row_update(&refused, 2));
    let failed = SendOutcome::Failed {
        status: None,
        reason: "r".to_string(),
    };
    assert_eq!(row_update(&failed, 1), row_update(&failed, 2));
}

#[test]
fn send_error_prefixes_the_status() {
    assert_eq!(send_error(Some(400), "bad"), "HTTP 400: bad");
    assert_eq!(send_error(Some(429), ""), "HTTP 429: ");
    assert_eq!(send_error(Some(499), "ошибка"), "HTTP 499: ошибка");
}

#[test]
fn send_error_without_a_status_is_the_reason() {
    assert_eq!(
        send_error(None, "not sent: URL missing"),
        "not sent: URL missing"
    );
    assert_eq!(send_error(None, ""), "");
}
