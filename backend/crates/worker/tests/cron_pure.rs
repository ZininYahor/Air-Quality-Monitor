//! Native tests for the pure part of `cron`: `scheduled_seconds`,
//! `is_cleanup_run`, `is_online`, `metric_column`, `lookup_from`, `send_queue`
//! and the constants. Nothing here touches D1, `Env` or Pushover.

use aqm_model::{
    AlertState, EventKind, NewEvent, Priority, Rule, RuleKind, RuleState, METRICS, ONLINE_WINDOW_S,
};
use aqm_worker::cron::{
    is_cleanup_run, is_online, lookup_from, metric_column, scheduled_seconds, send_queue, Outgoing,
    FRESH_GRACE_S, INTERVAL_S, MAX_SENDS_PER_RUN, MISSING_EXTRA_LOOKBACK_S,
};

const NOW: i64 = 1_700_000_000;

/// A whole hour (`:00:00`) in seconds.
const HOUR: i64 = 1_796_223_600;

// ---------------------------------------------------------------------------
// constants
// ---------------------------------------------------------------------------

#[test]
fn constants_are_the_documented_ones() {
    assert_eq!(INTERVAL_S, 300);
    assert_eq!(MAX_SENDS_PER_RUN, 10);
    assert_eq!(FRESH_GRACE_S, 120);
    assert_eq!(MISSING_EXTRA_LOOKBACK_S, 900);
}

#[test]
fn fresh_grace_is_shorter_than_the_interval() {
    // An event the schedule could not send is retried on its next run.
    let (grace, interval) = (FRESH_GRACE_S, INTERVAL_S);
    assert!(grace < interval);
    assert!(grace > 0);
}

#[test]
fn the_test_hour_is_a_whole_hour() {
    assert_eq!(HOUR % 3600, 0);
}

// ---------------------------------------------------------------------------
// scheduled_seconds
// ---------------------------------------------------------------------------

#[test]
fn scheduled_seconds_converts_milliseconds_to_seconds() {
    assert_eq!(scheduled_seconds(1_796_223_600_000.0), 1_796_223_600);
    assert_eq!(scheduled_seconds(1_796_223_600_000.0), HOUR);
    assert_eq!(scheduled_seconds(0.0), 0);
    assert_eq!(scheduled_seconds(1000.0), 1);
}

#[test]
fn scheduled_seconds_floors_the_fraction() {
    assert_eq!(scheduled_seconds(999.9), 0);
    assert_eq!(scheduled_seconds(999.0), 0);
    assert_eq!(scheduled_seconds(1999.9), 1);
    assert_eq!(scheduled_seconds(1_796_223_600_999.9), 1_796_223_600);
    assert_eq!(scheduled_seconds(1_796_223_599_999.0), 1_796_223_599);
}

#[test]
fn scheduled_seconds_of_nan_is_zero() {
    assert_eq!(scheduled_seconds(f64::NAN), 0);
    assert_eq!(scheduled_seconds(-f64::NAN), 0);
}

#[test]
fn scheduled_seconds_floors_negative_values_downward() {
    assert_eq!(scheduled_seconds(-1.0), -1);
    assert_eq!(scheduled_seconds(-0.5), -1);
    assert_eq!(scheduled_seconds(-999.9), -1);
    assert_eq!(scheduled_seconds(-1000.0), -1);
    assert_eq!(scheduled_seconds(-1000.1), -2);
    assert_eq!(scheduled_seconds(-2000.0), -2);
    // Negative zero is still zero.
    assert_eq!(scheduled_seconds(-0.0), 0);
}

#[test]
fn scheduled_seconds_saturates_at_the_ends_of_i64() {
    assert_eq!(scheduled_seconds(f64::INFINITY), i64::MAX);
    assert_eq!(scheduled_seconds(f64::NEG_INFINITY), i64::MIN);
    assert_eq!(scheduled_seconds(f64::MAX), i64::MAX);
    assert_eq!(scheduled_seconds(f64::MIN), i64::MIN);
}

// ---------------------------------------------------------------------------
// is_cleanup_run
// ---------------------------------------------------------------------------

#[test]
fn cleanup_runs_in_the_first_five_minutes_of_the_hour() {
    assert!(is_cleanup_run(HOUR)); // :00:00
    assert!(is_cleanup_run(HOUR + 1)); // :00:01
    assert!(is_cleanup_run(HOUR + 299)); // :04:59
    assert!(is_cleanup_run(HOUR + 3600)); // next hour
    assert!(is_cleanup_run(HOUR + 3600 + 299));
    assert!(is_cleanup_run(HOUR - 3600));
}

#[test]
fn cleanup_does_not_run_later_in_the_hour() {
    assert!(!is_cleanup_run(HOUR + 300)); // :05:00
    assert!(!is_cleanup_run(HOUR + 301));
    assert!(!is_cleanup_run(HOUR + 1800)); // :30:00
    assert!(!is_cleanup_run(HOUR + 3599)); // :59:59
    assert!(!is_cleanup_run(HOUR - 1)); // :59:59 of the hour before
}

#[test]
fn cleanup_runs_at_zero() {
    assert!(is_cleanup_run(0));
    assert!(is_cleanup_run(299));
    assert!(!is_cleanup_run(300));
    assert!(!is_cleanup_run(3599));
    assert!(is_cleanup_run(3600));
}

#[test]
fn cleanup_of_a_negative_time_uses_the_euclidean_remainder() {
    // -1 is :59:59 of the hour before, not 0.
    assert!(!is_cleanup_run(-1));
    assert!(is_cleanup_run(-3600)); // :00:00
    assert!(!is_cleanup_run(-3601));
    assert!(is_cleanup_run(-3301)); // :04:59
    assert!(!is_cleanup_run(-3300)); // :05:00
    assert!(is_cleanup_run(-7200));
}

#[test]
fn cleanup_does_not_panic_at_the_ends_of_i64() {
    // Compared with the remainder worked out in i128, a different formula.
    for s in [i64::MIN, i64::MIN + 1, i64::MAX - 1, i64::MAX] {
        let expected = (i128::from(s) % 3600 + 3600) % 3600 < 300;
        assert_eq!(is_cleanup_run(s), expected, "{s}");
    }
}

#[test]
fn exactly_one_run_of_each_hour_does_the_cleanup() {
    // One day of 5-minute ticks.
    let ticks: Vec<i64> = (0..288).map(|n| HOUR + n * INTERVAL_S).collect();
    let cleanups: Vec<i64> = ticks
        .iter()
        .copied()
        .filter(|&s| is_cleanup_run(s))
        .collect();
    assert_eq!(cleanups.len(), 24);
    assert!(cleanups.iter().all(|s| s % 3600 == 0));
}

#[test]
fn a_real_schedule_time_feeds_the_cleanup_check() {
    // `scheduled_seconds` of a cron time on the hour, and 5 minutes after it.
    assert!(is_cleanup_run(scheduled_seconds(1_796_223_600_000.0)));
    assert!(!is_cleanup_run(scheduled_seconds(1_796_223_900_000.0)));
}

// ---------------------------------------------------------------------------
// is_online
// ---------------------------------------------------------------------------

#[test]
fn online_window_is_150_seconds() {
    assert_eq!(ONLINE_WINDOW_S, 150);
}

#[test]
fn device_is_online_up_to_150_seconds_after_its_last_packet() {
    assert!(is_online(NOW, NOW)); // age 0
    assert!(is_online(NOW - 1, NOW));
    assert!(is_online(NOW - 149, NOW));
    assert!(is_online(NOW - 150, NOW)); // age 150
    assert!(is_online(NOW - ONLINE_WINDOW_S, NOW));
}

#[test]
fn device_is_offline_from_151_seconds() {
    assert!(!is_online(NOW - 151, NOW)); // age 151
    assert!(!is_online(NOW - ONLINE_WINDOW_S - 1, NOW));
    assert!(!is_online(NOW - 3600, NOW));
    assert!(!is_online(0, NOW));
}

#[test]
fn a_last_seen_in_the_future_counts_as_online() {
    assert!(is_online(NOW + 1, NOW));
    assert!(is_online(NOW + 600, NOW));
    assert!(is_online(NOW + 1_000_000_000, NOW));
}

#[test]
fn is_online_does_not_panic_at_the_ends_of_i64() {
    // A huge age saturates and stays offline.
    assert!(!is_online(i64::MIN, 0));
    assert!(!is_online(i64::MIN, NOW));
    assert!(!is_online(i64::MIN, i64::MAX));
    // A last_seen far in the future is online.
    assert!(is_online(i64::MAX, 0));
    assert!(is_online(i64::MAX, NOW));
    assert!(is_online(i64::MAX, i64::MIN));
    // Equal times are age 0.
    assert!(is_online(i64::MIN, i64::MIN));
    assert!(is_online(i64::MAX, i64::MAX));
    // Edges of the window next to the ends.
    assert!(is_online(i64::MAX - 150, i64::MAX));
    assert!(!is_online(i64::MAX - 151, i64::MAX));
}

// ---------------------------------------------------------------------------
// metric_column
// ---------------------------------------------------------------------------

/// A rule with the given metric and hold; the rest is irrelevant to the helpers.
fn rule_with(kind: RuleKind, metric: Option<&str>, hold_s: i64) -> Rule {
    Rule {
        id: 1,
        device_id: None,
        kind,
        metric: metric.map(str::to_string),
        op: None,
        fire_at: None,
        clear_at: None,
        hold_s,
        title: "Test".to_string(),
        priority: Priority::Normal,
        enabled: true,
        updated_at: NOW,
    }
}

fn missing_rule(hold_s: i64) -> Rule {
    rule_with(RuleKind::Missing, Some("pm2_5_mass"), hold_s)
}

#[test]
fn metric_column_of_a_known_metric_is_that_metric() {
    let rule = rule_with(RuleKind::Missing, Some("pm2_5_mass"), 600);
    assert_eq!(metric_column(&rule), Some("pm2_5_mass"));
}

#[test]
fn metric_column_of_every_known_metric_maps_to_itself() {
    assert_eq!(METRICS.len(), 17);
    for name in METRICS {
        let rule = rule_with(RuleKind::Missing, Some(name), 600);
        assert_eq!(metric_column(&rule), Some(name), "{name}");
    }
}

#[test]
fn metric_column_without_a_metric_is_none() {
    assert_eq!(
        metric_column(&rule_with(RuleKind::Missing, None, 600)),
        None
    );
    assert_eq!(
        metric_column(&rule_with(RuleKind::Offline, None, 600)),
        None
    );
}

#[test]
fn metric_column_of_an_unknown_name_is_none() {
    for name in [
        "",
        " ",
        "nope",
        "temperature",
        "pm2_5",
        "PM2_5_MASS",
        "Pm2_5_mass",
        " pm2_5_mass",
        "pm2_5_mass ",
        "pm2_5_mass\n",
        "pm2_5_mass\0",
        "pm2.5_mass",
        "samples",
        "ts",
        "id",
        "device_id",
        "*",
    ] {
        let rule = rule_with(RuleKind::Missing, Some(name), 600);
        assert_eq!(metric_column(&rule), None, "{name:?}");
    }
}

#[test]
fn metric_column_never_lets_sql_through() {
    for name in [
        "ts; DROP",
        "ts; DROP TABLE samples",
        "pm2_5_mass; DROP TABLE samples",
        "pm2_5_mass--",
        "pm2_5_mass/*",
        "pm2_5_mass OR 1=1",
        "pm2_5_mass'",
        "\"pm2_5_mass\"",
        "pm2_5_mass), (SELECT 1",
        "1; DELETE FROM alert_rules",
    ] {
        let rule = rule_with(RuleKind::Missing, Some(name), 600);
        assert_eq!(metric_column(&rule), None, "{name:?}");
    }
}

#[test]
fn metric_column_ignores_the_rule_kind() {
    for kind in [RuleKind::Threshold, RuleKind::Offline, RuleKind::Missing] {
        let rule = rule_with(kind, Some("wifi_rssi"), 600);
        assert_eq!(metric_column(&rule), Some("wifi_rssi"));
    }
}

// ---------------------------------------------------------------------------
// lookup_from
// ---------------------------------------------------------------------------

fn state_of(state: AlertState) -> RuleState {
    RuleState {
        state,
        since: NOW - 1000,
        value: None,
        fired_at: None,
    }
}

#[test]
fn lookup_without_a_state_reaches_back_with_the_extra_lookback() {
    let rule = missing_rule(600);
    assert_eq!(
        lookup_from(&rule, None, NOW),
        NOW - 600 - MISSING_EXTRA_LOOKBACK_S
    );
    assert_eq!(lookup_from(&rule, None, NOW), NOW - 1500);
}

#[test]
fn lookup_of_a_firing_rule_has_no_extra_lookback() {
    let rule = missing_rule(600);
    let prev = state_of(AlertState::Firing);
    assert_eq!(lookup_from(&rule, Some(&prev), NOW), NOW - 600);
}

#[test]
fn lookup_of_a_clearing_rule_has_no_extra_lookback() {
    let rule = missing_rule(600);
    let prev = state_of(AlertState::Clearing);
    assert_eq!(lookup_from(&rule, Some(&prev), NOW), NOW - 600);
}

#[test]
fn lookup_of_an_ok_state_has_the_extra_lookback() {
    let rule = missing_rule(600);
    let prev = state_of(AlertState::Ok);
    assert_eq!(
        lookup_from(&rule, Some(&prev), NOW),
        NOW - 600 - MISSING_EXTRA_LOOKBACK_S
    );
}

#[test]
fn lookup_of_a_pending_state_has_the_extra_lookback() {
    let rule = missing_rule(600);
    let prev = state_of(AlertState::Pending);
    assert_eq!(
        lookup_from(&rule, Some(&prev), NOW),
        NOW - 600 - MISSING_EXTRA_LOOKBACK_S
    );
}

#[test]
fn lookup_depends_only_on_whether_the_state_is_active() {
    let rule = missing_rule(300);
    for (state, active) in [
        (AlertState::Ok, false),
        (AlertState::Pending, false),
        (AlertState::Firing, true),
        (AlertState::Clearing, true),
    ] {
        let mut prev = state_of(state);
        // Other fields of the state change nothing.
        prev.value = Some(42.0);
        prev.fired_at = Some(NOW - 5000);
        prev.since = 0;
        let extra = if active { 0 } else { MISSING_EXTRA_LOOKBACK_S };
        assert_eq!(
            lookup_from(&rule, Some(&prev), NOW),
            NOW - 300 - extra,
            "{state:?}"
        );
    }
}

#[test]
fn lookup_with_zero_hold_is_the_last_ts_or_the_extra_lookback() {
    let rule = missing_rule(0);
    assert_eq!(lookup_from(&rule, None, NOW), NOW - 900);
    assert_eq!(
        lookup_from(&rule, Some(&state_of(AlertState::Firing)), NOW),
        NOW
    );
}

#[test]
fn lookup_counts_a_negative_hold_as_zero() {
    for hold in [-1, -600, i64::MIN] {
        let rule = missing_rule(hold);
        assert_eq!(lookup_from(&rule, None, NOW), NOW - 900, "{hold}");
        assert_eq!(
            lookup_from(&rule, Some(&state_of(AlertState::Ok)), NOW),
            NOW - 900,
            "{hold}"
        );
        assert_eq!(
            lookup_from(&rule, Some(&state_of(AlertState::Firing)), NOW),
            NOW,
            "{hold}"
        );
        assert_eq!(
            lookup_from(&rule, Some(&state_of(AlertState::Clearing)), NOW),
            NOW,
            "{hold}"
        );
    }
}

#[test]
fn lookup_saturates_at_i64_min() {
    let firing = state_of(AlertState::Firing);

    // last_ts at the bottom: nothing can go lower.
    assert_eq!(lookup_from(&missing_rule(600), None, i64::MIN), i64::MIN);
    assert_eq!(
        lookup_from(&missing_rule(600), Some(&firing), i64::MIN),
        i64::MIN
    );
    assert_eq!(lookup_from(&missing_rule(0), None, i64::MIN), i64::MIN);

    // Only the extra lookback pushes it under.
    assert_eq!(
        lookup_from(&missing_rule(0), None, i64::MIN + 100),
        i64::MIN
    );
    assert_eq!(
        lookup_from(&missing_rule(0), Some(&firing), i64::MIN + 100),
        i64::MIN + 100
    );

    // A huge hold saturates in the first step, the extra in the second.
    assert_eq!(lookup_from(&missing_rule(i64::MAX), None, 0), i64::MIN);
    assert_eq!(
        lookup_from(&missing_rule(i64::MAX), Some(&firing), 0),
        -i64::MAX
    );
    assert_eq!(
        lookup_from(&missing_rule(i64::MAX), Some(&firing), -2),
        i64::MIN
    );
    assert_eq!(
        lookup_from(&missing_rule(i64::MAX), Some(&firing), i64::MIN),
        i64::MIN
    );
}

#[test]
fn lookup_works_near_the_top_of_i64() {
    assert_eq!(
        lookup_from(&missing_rule(600), None, i64::MAX),
        i64::MAX - 600 - 900
    );
    assert_eq!(
        lookup_from(
            &missing_rule(600),
            Some(&state_of(AlertState::Firing)),
            i64::MAX
        ),
        i64::MAX - 600
    );
}

#[test]
fn lookup_never_goes_above_last_ts() {
    for hold in [-5, 0, 1, 600, 86_400] {
        for prev in [None, Some(state_of(AlertState::Firing))] {
            assert!(lookup_from(&missing_rule(hold), prev.as_ref(), NOW) <= NOW);
        }
    }
}

// ---------------------------------------------------------------------------
// send_queue
// ---------------------------------------------------------------------------

fn event(kind: EventKind, title: &str) -> NewEvent {
    NewEvent {
        kind,
        ts: NOW,
        value: None,
        title: title.to_string(),
        message: format!("message of {title}"),
        priority: Priority::Normal,
    }
}

fn out(id: i64, title: &str) -> Outgoing {
    Outgoing {
        id,
        attempts: 0,
        event: event(EventKind::Fired, title),
    }
}

fn ids(queue: &[Outgoing]) -> Vec<i64> {
    queue.iter().map(|item| item.id).collect()
}

#[test]
fn queue_of_empty_inputs_is_empty() {
    assert!(send_queue(vec![], vec![], MAX_SENDS_PER_RUN).is_empty());
    assert!(send_queue(vec![], vec![], 0).is_empty());
    assert!(send_queue(vec![], vec![], usize::MAX).is_empty());
}

#[test]
fn queue_merges_retries_and_fresh_events_in_id_order() {
    let retries = vec![out(7, "r7"), out(2, "r2"), out(5, "r5")];
    let fresh = vec![out(9, "f9"), out(1, "f1"), out(6, "f6")];
    let queue = send_queue(retries, fresh, MAX_SENDS_PER_RUN);
    assert_eq!(ids(&queue), vec![1, 2, 5, 6, 7, 9]);
}

#[test]
fn queue_sorts_ids_as_numbers() {
    let queue = send_queue(
        vec![out(100, "a"), out(9, "b")],
        vec![out(10, "c"), out(2, "d")],
        MAX_SENDS_PER_RUN,
    );
    assert_eq!(ids(&queue), vec![2, 9, 10, 100]);
}

#[test]
fn queue_of_one_side_only_is_that_side_sorted() {
    let only_retries = send_queue(vec![out(3, "a"), out(1, "b")], vec![], MAX_SENDS_PER_RUN);
    assert_eq!(ids(&only_retries), vec![1, 3]);

    let only_fresh = send_queue(vec![], vec![out(4, "a"), out(2, "b")], MAX_SENDS_PER_RUN);
    assert_eq!(ids(&only_fresh), vec![2, 4]);
}

#[test]
fn queue_keeps_a_duplicate_id_once() {
    // The same event is both a retry candidate and a fresh one.
    let queue = send_queue(
        vec![out(3, "a"), out(5, "b")],
        vec![out(5, "b"), out(8, "c")],
        MAX_SENDS_PER_RUN,
    );
    assert_eq!(ids(&queue), vec![3, 5, 8]);
}

#[test]
fn queue_keeps_a_duplicate_id_once_inside_one_input() {
    let queue = send_queue(
        vec![out(2, "a"), out(2, "a"), out(2, "a")],
        vec![out(4, "b"), out(4, "b")],
        MAX_SENDS_PER_RUN,
    );
    assert_eq!(ids(&queue), vec![2, 4]);
}

#[test]
fn queue_of_all_equal_ids_is_one_item() {
    let queue = send_queue(vec![out(1, "a")], vec![out(1, "a")], MAX_SENDS_PER_RUN);
    assert_eq!(ids(&queue), vec![1]);
}

#[test]
fn queue_keeps_the_retry_copy_of_a_duplicate() {
    // Characterization beyond the scope: retries come first, the sort is
    // stable, so the retry copy (with its `attempts`) is the one that is kept.
    let retry = Outgoing {
        id: 5,
        attempts: 3,
        event: event(EventKind::Fired, "retry copy"),
    };
    let fresh = Outgoing {
        id: 5,
        attempts: 0,
        event: event(EventKind::Fired, "fresh copy"),
    };
    let queue = send_queue(vec![retry.clone()], vec![fresh], MAX_SENDS_PER_RUN);
    assert_eq!(queue, vec![retry]);
}

#[test]
fn queue_with_cap_zero_is_empty() {
    let queue = send_queue(vec![out(1, "a"), out(2, "b")], vec![out(3, "c")], 0);
    assert!(queue.is_empty());
}

#[test]
fn queue_cap_keeps_the_lowest_ids() {
    let retries = vec![out(9, "r9"), out(3, "r3"), out(12, "r12")];
    let fresh = vec![out(1, "f1"), out(11, "f11"), out(4, "f4")];
    assert_eq!(ids(&send_queue(retries.clone(), fresh.clone(), 1)), vec![1]);
    assert_eq!(
        ids(&send_queue(retries.clone(), fresh.clone(), 3)),
        vec![1, 3, 4]
    );
    assert_eq!(ids(&send_queue(retries, fresh, 5)), vec![1, 3, 4, 9, 11]);
}

#[test]
fn queue_cap_at_or_above_the_length_keeps_everything() {
    let retries = vec![out(2, "a"), out(1, "b")];
    let fresh = vec![out(3, "c")];
    assert_eq!(
        ids(&send_queue(retries.clone(), fresh.clone(), 3)),
        vec![1, 2, 3]
    );
    assert_eq!(
        ids(&send_queue(retries.clone(), fresh.clone(), 4)),
        vec![1, 2, 3]
    );
    assert_eq!(ids(&send_queue(retries, fresh, usize::MAX)), vec![1, 2, 3]);
}

#[test]
fn queue_duplicates_do_not_use_up_the_cap() {
    // Sorted: 1, 1, 1, 2, 3. The cap counts distinct ids.
    let queue = send_queue(
        vec![out(1, "a"), out(1, "a"), out(3, "c")],
        vec![out(1, "a"), out(2, "b")],
        2,
    );
    assert_eq!(ids(&queue), vec![1, 2]);
}

#[test]
fn queue_at_the_per_run_cap_sends_the_ten_oldest() {
    let retries: Vec<Outgoing> = (1..=8).map(|id| out(id * 2, "r")).collect(); // 2, 4 .. 16
    let fresh: Vec<Outgoing> = (1..=8).map(|id| out(id * 2 + 1, "f")).collect(); // 3, 5 .. 17
    let queue = send_queue(retries, fresh, MAX_SENDS_PER_RUN);
    assert_eq!(queue.len(), MAX_SENDS_PER_RUN);
    assert_eq!(ids(&queue), vec![2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
}

#[test]
fn queue_keeps_the_items_unchanged() {
    let mut resolved = out(2, "resolved");
    resolved.attempts = 4;
    resolved.event.kind = EventKind::Resolved;
    resolved.event.priority = Priority::Quiet;
    resolved.event.value = Some(12.5);
    let fired = out(1, "fired");

    let queue = send_queue(
        vec![resolved.clone()],
        vec![fired.clone()],
        MAX_SENDS_PER_RUN,
    );
    assert_eq!(queue, vec![fired, resolved]);
}
