//! Native tests for the pure parts of `ingest`: `evaluate`, `redact` and the
//! SQL constants (checked against `migrations/0001_init.sql`). The handler
//! itself (`handle`, `store`, ...) needs D1 and is not called here.

use std::collections::{BTreeMap, BTreeSet};

use aqm_alerts::RESOLVED_SUFFIX;
use aqm_model::{
    metric_index, AlertState, Batch, EventKind, Op, Priority, Rule, RuleKind, RuleState, Step,
    METRICS, METRIC_COUNT,
};
use aqm_worker::db::{KeyedState, RULE_COLUMNS, STATE_COLUMNS};
use aqm_worker::ingest::{
    evaluate, redact, validate_batch, DEVICE_SQL, DEVICE_UPDATE_SQL, EVENT_SQL, EVENT_UPDATE_SQL,
    MAX_EXTRA_JSON_BYTES, MAX_EXTRA_METRICS, MAX_LABEL_BYTES, NEW_DEVICE_SQL, RULES_SQL,
    SAMPLE_SQL, STATES_SQL, STATE_SQL, STATE_UPDATE_SQL,
};

// ---------------------------------------------------------------------------
// Builders
// ---------------------------------------------------------------------------

/// Sample time of the packet; `NOW` (server time) is deliberately different.
const TS: i64 = 1_700_000_000;
const NOW: i64 = 1_700_000_042;
const DEVICE: i64 = 3;

/// A global, enabled `gt 25` threshold rule on `metric`, `hold_s` 0.
fn threshold(id: i64, metric: &str) -> Rule {
    Rule {
        id,
        device_id: None,
        kind: RuleKind::Threshold,
        metric: Some(metric.to_owned()),
        op: Some(Op::Gt),
        fire_at: Some(25.0),
        clear_at: None,
        hold_s: 0,
        title: format!("Rule {id}"),
        priority: Priority::High,
        enabled: true,
        updated_at: 1,
    }
}

/// A global, enabled `offline` rule (fires after 300 s of silence).
fn offline(id: i64) -> Rule {
    Rule {
        kind: RuleKind::Offline,
        metric: None,
        op: None,
        fire_at: None,
        hold_s: 300,
        priority: Priority::Normal,
        ..threshold(id, "unused")
    }
}

/// A global, enabled `missing` rule.
fn missing(id: i64) -> Rule {
    Rule {
        kind: RuleKind::Missing,
        op: None,
        fire_at: None,
        hold_s: 900,
        ..threshold(id, "pm2_5_mass")
    }
}

/// A packet at `ts` carrying the given known metrics.
fn batch(ts: i64, values: &[(&str, f64)]) -> Batch {
    let mut batch = Batch {
        device_key: "aqm-01".to_owned(),
        location: None,
        firmware: None,
        ts,
        values: [None; METRIC_COUNT],
        extra: Vec::new(),
    };
    for (name, value) in values {
        let index = metric_index(name).expect("a known metric");
        batch.values[index] = Some(*value);
    }
    batch
}

fn keyed(rule_id: i64, device_id: i64, state: AlertState, fired_at: Option<i64>) -> KeyedState {
    KeyedState {
        rule_id,
        device_id,
        state: RuleState {
            state,
            since: TS - 600,
            value: Some(30.0),
            fired_at,
        },
    }
}

fn firing(rule_id: i64, device_id: i64) -> KeyedState {
    keyed(rule_id, device_id, AlertState::Firing, Some(TS - 600))
}

fn run(
    rules: &[Rule],
    states: &[KeyedState],
    batch: &Batch,
    last_ts: Option<i64>,
) -> Vec<(i64, Step)> {
    evaluate(rules, states, DEVICE, batch, last_ts, NOW)
}

fn ids(steps: &[(i64, Step)]) -> Vec<i64> {
    steps.iter().map(|(id, _)| *id).collect()
}

fn only(steps: Vec<(i64, Step)>) -> (i64, Step) {
    assert_eq!(steps.len(), 1, "expected exactly one step: {steps:?}");
    steps.into_iter().next().unwrap()
}

// ---------------------------------------------------------------------------
// evaluate: threshold rules
// ---------------------------------------------------------------------------

#[test]
fn threshold_fires_on_a_new_device_at_the_sample_time() {
    let rule = threshold(1, "pm2_5_mass");
    let steps = run(
        std::slice::from_ref(&rule),
        &[],
        &batch(TS, &[("pm2_5_mass", 30.0)]),
        None,
    );
    let (id, step) = only(steps);
    assert_eq!(id, 1);

    assert_eq!(
        step.state,
        Some(RuleState {
            state: AlertState::Firing,
            since: TS,
            value: Some(30.0),
            fired_at: Some(TS),
        })
    );
    let event = step.event.as_ref().expect("a fired event");
    assert_eq!(event.kind, EventKind::Fired);
    // The sample time, not the server time.
    assert_eq!(event.ts, TS);
    assert_ne!(event.ts, NOW);
    assert_eq!(event.value, Some(30.0));
    assert_eq!(event.title, "Rule 1");
    assert_eq!(event.priority, Priority::High);
    assert!(event.message.contains("30"), "{}", event.message);

    // The same step the alert engine gives for this value.
    assert_eq!(
        step,
        aqm_alerts::step_threshold(&rule, None, Some(30.0), TS)
    );
}

#[test]
fn threshold_runs_only_on_a_sample_newer_than_every_stored_one() {
    let rules = [threshold(1, "pm2_5_mass")];
    let packet = batch(TS, &[("pm2_5_mass", 30.0)]);

    // Same time (a duplicate), later, much later: no threshold step.
    for last_ts in [TS, TS + 1, TS + 100_000] {
        let steps = run(&rules, &[], &packet, Some(last_ts));
        assert!(steps.is_empty(), "last_ts {last_ts}: {steps:?}");
    }
    // One second older than the packet, and a new device: evaluated.
    for last_ts in [Some(TS - 1), Some(TS - 100_000), None] {
        let steps = run(&rules, &[], &packet, last_ts);
        assert_eq!(ids(&steps), vec![1], "last_ts {last_ts:?}");
    }
}

#[test]
fn old_samples_do_not_rewrite_a_firing_state() {
    // An older sample is stored but never rewrites the present state.
    let rules = [threshold(1, "pm2_5_mass")];
    let normal = batch(TS, &[("pm2_5_mass", 10.0)]);
    let states = [firing(1, DEVICE)];
    assert!(run(&rules, &states, &normal, Some(TS)).is_empty());
    assert!(run(&rules, &states, &normal, Some(TS + 60)).is_empty());
    // The same sample, newer than the stored ones, resolves it.
    let (_, step) = only(run(&rules, &states, &normal, Some(TS - 1)));
    assert_eq!(step.event.expect("an event").kind, EventKind::Resolved);
}

#[test]
fn threshold_reads_the_metric_of_the_rule() {
    // For every metric: a packet with only that metric at 30 fires the rule
    // on that metric and none of the rules on the other metrics.
    let rules: Vec<Rule> = METRICS
        .iter()
        .enumerate()
        .map(|(i, name)| threshold(100 + i as i64, name))
        .collect();
    for (i, name) in METRICS.iter().enumerate() {
        let steps = run(&rules, &[], &batch(TS, &[(*name, 30.0)]), None);
        assert_eq!(ids(&steps), vec![100 + i as i64], "metric {name}");
    }
}

#[test]
fn threshold_with_the_metric_absent_from_the_packet_gives_no_step() {
    let rules = [threshold(1, "pm2_5_mass")];
    // The packet has other metrics only.
    let packet = batch(TS, &[("temperature_celsius", 99.0), ("pm10_mass", 99.0)]);
    assert!(run(&rules, &[], &packet, None).is_empty());
    // And with a firing state nothing changes either: absent is not "normal".
    assert!(run(&rules, &[firing(1, DEVICE)], &packet, None).is_empty());
    // A packet with no values at all.
    assert!(run(&rules, &[], &batch(TS, &[]), None).is_empty());
}

#[test]
fn threshold_on_a_metric_outside_metrics_gives_no_step() {
    // The packet carries the metric in `extra`, but the rule cannot read it.
    let rules = [threshold(1, "radon_bq")];
    let mut packet = batch(TS, &[("pm2_5_mass", 30.0)]);
    packet.extra.push(("radon_bq".to_owned(), 99.0));
    assert!(run(&rules, &[], &packet, None).is_empty());

    // A rule without a metric.
    let mut no_metric = threshold(2, "pm2_5_mass");
    no_metric.metric = None;
    assert!(run(&[no_metric], &[], &packet, None).is_empty());
}

#[test]
fn disabled_rules_are_not_evaluated() {
    let mut disabled = threshold(1, "pm2_5_mass");
    disabled.enabled = false;
    let packet = batch(TS, &[("pm2_5_mass", 30.0)]);
    assert!(run(&[disabled], &[], &packet, None).is_empty());

    // A disabled offline rule does not resolve a firing state either.
    let mut disabled = offline(2);
    disabled.enabled = false;
    assert!(run(&[disabled], &[firing(2, DEVICE)], &packet, None).is_empty());
}

#[test]
fn rules_bound_to_another_device_are_not_evaluated() {
    let packet = batch(TS, &[("pm2_5_mass", 30.0)]);

    let mut other = threshold(1, "pm2_5_mass");
    other.device_id = Some(DEVICE + 1);
    assert!(run(&[other], &[], &packet, None).is_empty());

    let mut this = threshold(2, "pm2_5_mass");
    this.device_id = Some(DEVICE);
    assert_eq!(ids(&run(&[this], &[], &packet, None)), vec![2]);

    // Offline rules follow the same binding.
    let mut other = offline(3);
    other.device_id = Some(DEVICE + 1);
    assert!(run(&[other], &[firing(3, DEVICE)], &packet, None).is_empty());
    let mut this = offline(4);
    this.device_id = Some(DEVICE);
    assert_eq!(
        ids(&run(&[this], &[firing(4, DEVICE)], &packet, None)),
        vec![4]
    );
}

#[test]
fn previous_state_must_match_rule_and_device() {
    let rules = [threshold(1, "pm2_5_mass")];
    let bad = batch(TS, &[("pm2_5_mass", 30.0)]);
    let normal = batch(TS, &[("pm2_5_mass", 10.0)]);
    // Rows of another device, and of another rule on this device.
    let foreign = [firing(1, DEVICE + 1), firing(2, DEVICE)];

    // Matching state (firing): a bad value changes nothing, a normal one resolves.
    let own = [firing(1, DEVICE)];
    assert!(run(&rules, &own, &bad, None).is_empty());
    let (_, step) = only(run(&rules, &own, &normal, None));
    assert_eq!(step.event.expect("an event").kind, EventKind::Resolved);

    // Foreign rows are ignored: a bad value fires as if there were no state,
    // a normal value has nothing to resolve.
    let (_, step) = only(run(&rules, &foreign, &bad, None));
    assert_eq!(step.event.expect("an event").kind, EventKind::Fired);
    assert!(run(&rules, &foreign, &normal, None).is_empty());

    // The matching row is found among others, in any position.
    let mixed = [firing(2, DEVICE), firing(1, DEVICE + 1), firing(1, DEVICE)];
    assert!(run(&rules, &mixed, &bad, None).is_empty());
    let (_, step) = only(run(&rules, &mixed, &normal, None));
    assert_eq!(step.event.expect("an event").kind, EventKind::Resolved);
}

#[test]
fn steps_with_nothing_in_them_are_dropped() {
    let packet = batch(TS, &[("pm2_5_mass", 30.0), ("humidity_percent", 10.0)]);
    // Rule 1 sees a normal value and no state: nothing. Rule 2 fires.
    let rules = [threshold(1, "humidity_percent"), threshold(2, "pm2_5_mass")];
    assert_eq!(ids(&run(&rules, &[], &packet, None)), vec![2]);
    // Nothing at all.
    assert!(run(&rules[..1], &[], &packet, None).is_empty());
    assert!(run(&[], &[], &packet, None).is_empty());
    // An `ok` state with a normal value is no change.
    let ok = [keyed(1, DEVICE, AlertState::Ok, None)];
    assert!(run(&rules[..1], &ok, &packet, None).is_empty());
}

#[test]
fn a_state_without_an_event_is_kept() {
    // hold_s > 0: the first bad value is `pending`, which writes a state only.
    let mut rule = threshold(1, "pm2_5_mass");
    rule.hold_s = 600;
    let (_, step) = only(run(&[rule], &[], &batch(TS, &[("pm2_5_mass", 30.0)]), None));
    assert_eq!(step.state.expect("a state").state, AlertState::Pending);
    assert_eq!(step.event, None);
}

// ---------------------------------------------------------------------------
// evaluate: offline and missing rules
// ---------------------------------------------------------------------------

#[test]
fn offline_firing_state_resolves_on_any_packet() {
    let rule = offline(7);
    let packet = batch(TS, &[("pm2_5_mass", 10.0)]);
    // A new sample, a duplicate, an older sample and a new device.
    for last_ts in [Some(TS - 1), Some(TS), Some(TS + 500), None] {
        // With and without `fired_at`.
        for fired_at in [Some(TS - 600), None] {
            let states = [keyed(7, DEVICE, AlertState::Firing, fired_at)];
            let steps = run(std::slice::from_ref(&rule), &states, &packet, last_ts);
            let (id, step) = only(steps);
            assert_eq!(id, 7, "last_ts {last_ts:?}");
            // Contact is "now": the same step the alert engine gives for it.
            assert_eq!(
                step,
                aqm_alerts::step_offline(&rule, Some(&states[0].state), NOW, NOW),
                "last_ts {last_ts:?}, fired_at {fired_at:?}"
            );

            let state = step.state.expect("a state");
            assert_eq!(state.state, AlertState::Ok);
            // Server time, not the sample time.
            assert_eq!(state.since, NOW);
            assert_eq!(state.fired_at, None);

            let event = step.event.expect("an event");
            assert_eq!(event.kind, EventKind::Resolved);
            assert_eq!(event.ts, NOW);
            assert_eq!(event.priority, Priority::Quiet);
            assert_eq!(event.title, format!("Rule 7{RESOLVED_SUFFIX}"));
            assert!(
                event.message.starts_with("Снова на связи"),
                "last_ts {last_ts:?}, fired_at {fired_at:?}: {}",
                event.message
            );
        }
    }
}

#[test]
fn offline_resolves_when_the_sample_clock_is_far_behind() {
    // The device clock is 500 s behind the server (inside the allowed skew),
    // and the stored samples are newer. Contact is still server time.
    let sample_ts = NOW - 500;
    let packet = batch(sample_ts, &[("pm2_5_mass", 10.0)]);
    let (id, step) = only(run(&[offline(7)], &[firing(7, DEVICE)], &packet, Some(NOW)));
    assert_eq!(id, 7);
    assert_eq!(step.event.expect("an event").kind, EventKind::Resolved);
}

#[test]
fn offline_with_no_state_or_an_ok_state_gives_nothing() {
    let rules = [offline(7)];
    let packet = batch(TS, &[("pm2_5_mass", 10.0)]);
    for last_ts in [Some(TS - 1), Some(TS), None] {
        assert!(run(&rules, &[], &packet, last_ts).is_empty());
        let ok = [keyed(7, DEVICE, AlertState::Ok, None)];
        assert!(run(&rules, &ok, &packet, last_ts).is_empty());
    }
    // A firing row of another device or another rule is not this rule's state.
    let foreign = [firing(7, DEVICE + 1), firing(8, DEVICE)];
    assert!(run(&rules, &foreign, &packet, None).is_empty());
}

#[test]
fn missing_rules_never_give_a_step() {
    let rules = [missing(9)];
    // The metric is in the packet, so a firing rule would resolve on the schedule.
    let packet = batch(TS, &[("pm2_5_mass", 10.0)]);
    let states_list = [
        vec![],
        vec![firing(9, DEVICE)],
        vec![keyed(9, DEVICE, AlertState::Ok, None)],
        vec![keyed(9, DEVICE, AlertState::Clearing, Some(TS - 600))],
    ];
    for states in &states_list {
        for last_ts in [Some(TS - 1), Some(TS), None] {
            let steps = run(&rules, states, &packet, last_ts);
            assert!(steps.is_empty(), "{states:?} {last_ts:?}: {steps:?}");
        }
    }
    // And without the metric.
    assert!(run(&rules, &[firing(9, DEVICE)], &batch(TS, &[]), None).is_empty());
}

#[test]
fn offline_runs_when_threshold_is_skipped() {
    // A duplicate sample: no threshold step, but contact still resolves `offline`.
    let rules = [threshold(1, "pm2_5_mass"), offline(2)];
    let states = [firing(2, DEVICE)];
    let packet = batch(TS, &[("pm2_5_mass", 30.0)]);
    let steps = run(&rules, &states, &packet, Some(TS));
    assert_eq!(ids(&steps), vec![2]);
}

// ---------------------------------------------------------------------------
// evaluate: order
// ---------------------------------------------------------------------------

#[test]
fn output_follows_the_order_of_the_rules() {
    let packet = batch(TS, &[("pm2_5_mass", 30.0), ("humidity_percent", 60.0)]);
    let states = [firing(30, DEVICE), firing(5, DEVICE)];
    let rules = vec![
        offline(30),                          // resolves
        threshold(10, "pm2_5_mass"),          // fires
        missing(25),                          // never
        threshold(20, "humidity_percent"),    // fires
        threshold(15, "temperature_celsius"), // nothing: metric absent
        offline(5),                           // resolves
    ];
    assert_eq!(
        ids(&run(&rules, &states, &packet, None)),
        vec![30, 10, 20, 5]
    );

    // Reversed rules, reversed output: the ids are not sorted by the function.
    let reversed: Vec<Rule> = rules.into_iter().rev().collect();
    assert_eq!(
        ids(&run(&reversed, &states, &packet, None)),
        vec![5, 20, 10, 30]
    );
}

// ---------------------------------------------------------------------------
// redact
// ---------------------------------------------------------------------------

#[test]
fn redact_leaves_text_without_quotes_unchanged() {
    for text in [
        "expected value at line 1 column 1",
        "EOF while parsing a value at line 1 column 0",
        "it's a 'single' quoted word",
        "already … marked",
        "a, b: c; d (e) [f] {g}",
    ] {
        assert_eq!(redact(text), text);
    }
}

#[test]
fn redact_replaces_a_double_quoted_part() {
    assert_eq!(
        redact(r#"invalid type: string "abc", expected f64"#),
        r#"invalid type: string "…", expected f64"#
    );
    assert_eq!(redact(r#""abc""#), r#""…""#);
}

#[test]
fn redact_replaces_a_backtick_quoted_part() {
    assert_eq!(
        redact("missing field `resourceMetrics` at line 1 column 2"),
        "missing field `…` at line 1 column 2"
    );
    assert_eq!(
        redact("unknown variant `x`, expected one of `a`, `b`"),
        "unknown variant `…`, expected one of `…`, `…`"
    );
}

#[test]
fn redact_handles_an_escaped_quote_inside_a_double_quoted_part() {
    // `\"` does not close the part; nothing after it leaks.
    assert_eq!(
        redact(r#"unknown field "a\"b", end"#),
        r#"unknown field "…", end"#
    );
    assert_eq!(redact(r#"x "a\"SECRET" y"#), r#"x "…" y"#);
    // An escaped backslash before the closing quote: the quote closes.
    assert_eq!(redact(r#"string "a\\" tail"#), r#"string "…" tail"#);
}

#[test]
fn redact_treats_a_backslash_in_backticks_as_plain_text() {
    // Pins the current behaviour (not stated in the scope): only `"` escapes.
    assert_eq!(redact("name `a\\` tail"), "name `…` tail");
}

#[test]
fn redact_unterminated_quote_neither_panics_nor_closes_it() {
    assert_eq!(redact(r#"string "abc"#), r#"string "…"#);
    assert_eq!(redact("field `abc"), "field `…");
    // A lone quote, a trailing backslash, a trailing escaped quote.
    assert_eq!(redact("\""), "\"…");
    assert_eq!(redact(r#"string "abc\"#), r#"string "…"#);
    assert_eq!(redact(r#"string "abc\""#), r#"string "…"#);
    // Text before the unterminated part is kept.
    assert_eq!(redact(r#"a "x" b "y"#), r#"a "…" b "…"#);
}

#[test]
fn redact_handles_several_quoted_parts() {
    assert_eq!(redact(r#"a "x" b "y" c"#), r#"a "…" b "…" c"#);
    assert_eq!(redact(r#"a "x" b `y` c "z""#), r#"a "…" b `…` c "…""#);
    assert_eq!(redact(r#""x""y""#), r#""…""…""#);
}

#[test]
fn redact_ignores_the_other_kind_of_quote_inside_a_part() {
    assert_eq!(redact(r#""a`b" tail"#), r#""…" tail"#);
    assert_eq!(redact("`a\"b` tail"), "`…` tail");
}

#[test]
fn redact_empty_quoted_parts_get_the_mark_too() {
    assert_eq!(redact(r#"x "" y"#), r#"x "…" y"#);
    assert_eq!(redact("x `` y"), "x `…` y");
}

#[test]
fn redact_keeps_cyrillic_and_the_micro_sign_outside_quotes() {
    assert_eq!(redact("ошибка µ без кавычек"), "ошибка µ без кавычек");
    assert_eq!(
        redact("поле \"значение µg/m³\" не найдено"),
        "поле \"…\" не найдено"
    );
    assert_eq!(redact("поле `µ` ок µ"), "поле `…` ок µ");
    // Multi-byte characters right at the quotes.
    assert_eq!(redact("\"µ\"µ\"я\""), "\"…\"µ\"…\"");
    // An unterminated part that ends in a multi-byte character.
    assert_eq!(redact("поле \"значение µ"), "поле \"…");
}

#[test]
fn redact_empty_input_is_empty() {
    assert_eq!(redact(""), "");
}

#[test]
fn redact_is_idempotent_on_its_own_output() {
    for text in [
        r#"invalid type: string "abc", expected f64"#,
        "missing field `x` at line 1",
        "поле \"µ\" не найдено",
    ] {
        let once = redact(text);
        assert_eq!(redact(&once), once);
    }
}

#[test]
fn redact_keeps_the_body_out_of_a_real_parser_error() {
    // A real error text of the OTLP parser: serde quotes the offending piece.
    let body = br#"{"resourceMetrics": "SECRET-BODY-FRAGMENT"}"#;
    let reason = aqm_otlp::parse(body, TS)
        .expect_err("not a packet")
        .to_string();
    assert!(
        reason.contains("SECRET-BODY-FRAGMENT"),
        "the parser no longer quotes the body, this check is empty: {reason}"
    );
    let redacted = redact(&reason);
    assert!(!redacted.contains("SECRET-BODY-FRAGMENT"), "{redacted}");
    assert!(redacted.contains('…'), "{redacted}");
}

// ---------------------------------------------------------------------------
// validate_batch
// ---------------------------------------------------------------------------

#[test]
fn validate_batch_accepts_normal_and_boundary_batches() {
    let mut b = batch(TS, &[("pm2_5_mass", 10.0)]);
    b.device_key = "a".repeat(MAX_LABEL_BYTES);
    b.location = Some("b".repeat(MAX_LABEL_BYTES));
    b.firmware = Some("c".repeat(MAX_LABEL_BYTES));
    b.extra = (0..MAX_EXTRA_METRICS)
        .map(|i| (format!("m{i}"), i as f64))
        .collect();
    assert_eq!(validate_batch(&b), Ok(()));
}

#[test]
fn validate_batch_rejects_oversized_labels_and_extra() {
    let mut b = batch(TS, &[("pm2_5_mass", 10.0)]);
    b.device_key = "a".repeat(MAX_LABEL_BYTES + 1);
    assert_eq!(validate_batch(&b).unwrap_err().status, 400);

    let mut b = batch(TS, &[("pm2_5_mass", 10.0)]);
    b.device_key = "bad\nid".to_owned();
    assert_eq!(validate_batch(&b).unwrap_err().status, 400);

    let mut b = batch(TS, &[("pm2_5_mass", 10.0)]);
    b.location = Some("x".repeat(MAX_LABEL_BYTES + 1));
    assert_eq!(validate_batch(&b).unwrap_err().status, 400);

    let mut b = batch(TS, &[("pm2_5_mass", 10.0)]);
    b.extra = (0..=MAX_EXTRA_METRICS)
        .map(|i| (format!("m{i}"), 1.0))
        .collect();
    assert_eq!(validate_batch(&b).unwrap_err().status, 400);

    let mut b = batch(TS, &[("pm2_5_mass", 10.0)]);
    b.extra = vec![("k".repeat(MAX_EXTRA_JSON_BYTES), 1.0)];
    assert_eq!(validate_batch(&b).unwrap_err().status, 400);
}

// ---------------------------------------------------------------------------
// SQL constants
// ---------------------------------------------------------------------------

/// The ten statements: name, text, the tables it names, and how many
/// values the handler binds to it (read from `read_statements`,
/// `insert_device` and `write_statements`).
const STATEMENTS: [(&str, &str, &[&str], usize); 10] = [
    ("DEVICE_SQL", DEVICE_SQL, &["devices"], 1),
    ("RULES_SQL", RULES_SQL, &["alert_rules", "devices"], 1),
    ("STATES_SQL", STATES_SQL, &["alert_state", "devices"], 1),
    ("NEW_DEVICE_SQL", NEW_DEVICE_SQL, &["devices"], 5),
    ("SAMPLE_SQL", SAMPLE_SQL, &["samples"], 20),
    ("DEVICE_UPDATE_SQL", DEVICE_UPDATE_SQL, &["devices"], 5),
    ("STATE_SQL", STATE_SQL, &["alert_state", "alert_rules"], 7),
    (
        "STATE_UPDATE_SQL",
        STATE_UPDATE_SQL,
        &["alert_state", "alert_rules"],
        9,
    ),
    (
        "EVENT_SQL",
        EVENT_SQL,
        &["alert_events", "alert_state", "alert_rules"],
        9,
    ),
    (
        "EVENT_UPDATE_SQL",
        EVENT_UPDATE_SQL,
        &["alert_events", "alert_state", "alert_rules"],
        11,
    ),
];

/// Words the statements use besides table and column names.
const KEYWORDS: [&str; 23] = [
    "SELECT",
    "FROM",
    "WHERE",
    "AND",
    "OR",
    "NOT",
    "IN",
    "IS",
    "NULL",
    "INSERT",
    "INTO",
    "VALUES",
    "ON",
    "CONFLICT",
    "DO",
    "UPDATE",
    "SET",
    "NOTHING",
    "EXISTS",
    "RETURNING",
    "MAX",
    "COALESCE",
    "excluded",
];

#[derive(Default)]
struct Table {
    columns: BTreeSet<String>,
    /// `NOT NULL` without a default, and primary key columns: an insert must give them.
    required: BTreeSet<String>,
    /// `PRIMARY KEY (...)` and single-column `UNIQUE` / `PRIMARY KEY`.
    keys: Vec<Vec<String>>,
}

/// The text of `migrations/0001_init.sql`.
fn schema_text() -> String {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations/0001_init.sql");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Every `CREATE TABLE` of the schema, read line by line (one column per line).
fn schema() -> BTreeMap<String, Table> {
    let text = schema_text();
    let mut tables = BTreeMap::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let Some(rest) = line.trim().strip_prefix("CREATE TABLE ") else {
            continue;
        };
        let name = rest.trim_end_matches('(').trim().to_owned();
        let mut table = Table::default();
        for line in lines.by_ref() {
            let line = line.split("--").next().unwrap_or("").trim();
            let line = line.trim_end_matches(',');
            if line.starts_with(')') {
                break;
            }
            let Some(first) = line.split_whitespace().next() else {
                continue;
            };
            if line.starts_with("PRIMARY KEY") {
                let inner = line.split_once('(').and_then(|(_, r)| r.split_once(')'));
                let key: Vec<String> = inner
                    .expect("PRIMARY KEY (...)")
                    .0
                    .split(',')
                    .map(|c| c.trim().to_owned())
                    .collect();
                table.required.extend(key.iter().cloned());
                table.keys.push(key);
            } else if ["FOREIGN", "UNIQUE", "CHECK", "CONSTRAINT"].contains(&first) {
                // Table constraints and continuation lines: no column here.
            } else {
                let column = first.to_owned();
                if line.contains("NOT NULL") && !line.contains("DEFAULT") {
                    table.required.insert(column.clone());
                }
                if line.contains("UNIQUE") || line.contains("PRIMARY KEY") {
                    table.keys.push(vec![column.clone()]);
                }
                table.columns.insert(column);
            }
        }
        tables.insert(name, table);
    }
    tables
}

/// The identifiers of a statement: text literals, placeholders and numbers dropped.
fn words(sql: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_text = false;
    for c in sql.chars().chain(std::iter::once(' ')) {
        if c == '\'' {
            in_text = !in_text;
        }
        if !in_text && (c.is_ascii_alphanumeric() || c == '_') {
            word.push(c);
            continue;
        }
        // A word that starts with a digit is a number or the number of a `?3`.
        if !word.is_empty() && !word.starts_with(|c: char| c.is_ascii_digit()) {
            words.push(word.clone());
        }
        word.clear();
    }
    words
}

/// The numbers of the `?N` placeholders, in order of appearance.
fn placeholders(sql: &str) -> Vec<usize> {
    sql.split('?')
        .skip(1)
        .map(|rest| {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            digits
                .parse()
                .unwrap_or_else(|_| panic!("`?` without a number in {sql}"))
        })
        .collect()
}

/// Table, column list and value list of an `INSERT INTO t (cols) VALUES (...)`
/// or `INSERT INTO t (cols) SELECT ... WHERE ...`.
fn insert_parts(sql: &str) -> (String, Vec<String>, Vec<String>) {
    let rest = sql.strip_prefix("INSERT INTO ").expect("an INSERT");
    let (table, rest) = rest.split_once(" (").expect("a column list");
    let (columns, rest) = rest.split_once(')').expect("a closed column list");
    let rest = rest.trim_start();
    let values = if let Some(values) = rest.strip_prefix("VALUES (") {
        values.split_once(')').expect("a closed VALUES list").0
    } else {
        let select = rest.strip_prefix("SELECT ").expect("VALUES or SELECT");
        select.split(" WHERE ").next().unwrap()
    };
    let split = |list: &str| list.split(',').map(|v| v.trim().to_owned()).collect();
    (table.to_owned(), split(columns), split(values))
}

fn find(name: &str) -> &'static str {
    STATEMENTS
        .iter()
        .find(|(n, ..)| *n == name)
        .map(|(_, sql, ..)| *sql)
        .unwrap()
}

#[test]
fn schema_reader_finds_the_tables() {
    // Guards the helpers above: a reader that finds nothing would pass every check.
    let schema = schema();
    let sizes: Vec<(&str, usize)> = schema
        .iter()
        .map(|(n, t)| (n.as_str(), t.columns.len()))
        .collect();
    assert_eq!(
        sizes,
        vec![
            ("alert_events", 12),
            ("alert_rules", 12),
            ("alert_state", 6),
            ("devices", 7),
            ("samples", 20),
        ]
    );
    assert!(schema["devices"]
        .keys
        .contains(&vec!["device_key".to_owned()]));
    assert!(schema["samples"]
        .keys
        .contains(&vec!["device_id".to_owned(), "ts".to_owned()]));
    assert!(schema["devices"].required.contains("last_ts"));
    assert!(!schema["alert_events"].required.contains("attempts"));
    assert!(!schema["alert_rules"].required.contains("priority"));
    assert!(schema["alert_events"].required.contains("priority"));
    // The word reader: literals, placeholders and numbers are not identifiers.
    assert_eq!(
        words("SELECT a FROM t WHERE k IN ('threshold') AND x = ?12 AND y = 1"),
        ["SELECT", "a", "FROM", "t", "WHERE", "k", "IN", "AND", "x", "AND", "y"]
    );
    assert_eq!(placeholders("a = ?1, b = ?10, c = ?1"), vec![1, 10, 1]);
}

#[test]
fn sample_sql_columns_are_the_samples_columns_in_metrics_order() {
    let (table, columns, _) = insert_parts(SAMPLE_SQL);
    assert_eq!(table, "samples");
    let expected = format!("device_id, ts, {}, extra", METRICS.join(", "));
    let expected: Vec<&str> = expected.split(", ").collect();
    assert_eq!(columns, expected);
    assert_eq!(columns.len(), METRIC_COUNT + 3);
}

#[test]
fn sample_sql_placeholders_are_exactly_1_to_20() {
    let (_, _, values) = insert_parts(SAMPLE_SQL);
    let expected: Vec<String> = (1..=20).map(|n| format!("?{n}")).collect();
    assert_eq!(values, expected);
    assert_eq!(placeholders(SAMPLE_SQL), (1..=20).collect::<Vec<usize>>());
}

#[test]
fn rules_sql_selects_exactly_the_rule_columns() {
    assert!(RULES_SQL.contains(RULE_COLUMNS), "{RULES_SQL}");
    let select = RULES_SQL
        .strip_prefix("SELECT ")
        .and_then(|rest| rest.split_once(" FROM "))
        .expect("SELECT ... FROM")
        .0;
    assert_eq!(select, RULE_COLUMNS);
}

#[test]
fn states_sql_selects_exactly_the_state_columns() {
    assert!(STATES_SQL.contains(STATE_COLUMNS), "{STATES_SQL}");
    let select = STATES_SQL
        .strip_prefix("SELECT ")
        .and_then(|rest| rest.split_once(" FROM "))
        .expect("SELECT ... FROM")
        .0;
    assert_eq!(select, STATE_COLUMNS);
}

/// What is wrong with a statement against the schema: a table that does not
/// exist or is not the expected one, or a word that is neither a keyword, a
/// table nor a column of the tables the statement names. Empty = fine.
fn schema_problems(
    sql: &str,
    expected_tables: &[&str],
    schema: &BTreeMap<String, Table>,
) -> Vec<String> {
    let words = words(sql);
    let mut problems = Vec::new();

    // Tables: the word after FROM, INTO and UPDATE (not `DO UPDATE SET`).
    let mut named = BTreeSet::new();
    for (i, word) in words.iter().enumerate() {
        let after_do = i > 0 && words[i - 1] == "DO";
        if matches!(word.as_str(), "FROM" | "INTO") || (word == "UPDATE" && !after_do) {
            match words.get(i + 1) {
                Some(table) if schema.contains_key(table) => {
                    named.insert(table.clone());
                }
                other => problems.push(format!("no table {other:?} in the schema")),
            }
        }
    }
    let expected: BTreeSet<String> = expected_tables.iter().map(|t| t.to_string()).collect();
    if named != expected {
        problems.push(format!("tables {named:?}, expected {expected:?}"));
    }

    // Everything else is a keyword or a column of one of those tables.
    let columns: BTreeSet<&String> = named.iter().flat_map(|t| &schema[t].columns).collect();
    for word in &words {
        if !(named.contains(word) || KEYWORDS.contains(&word.as_str()) || columns.contains(word)) {
            problems.push(format!("{word:?} is not a column of {named:?}"));
        }
    }
    problems
}

#[test]
fn statements_name_only_tables_and_columns_of_the_schema() {
    let schema = schema();
    for (name, sql, expected_tables, _) in STATEMENTS {
        let problems = schema_problems(sql, expected_tables, &schema);
        assert!(problems.is_empty(), "{name}: {problems:?}");
    }
}

#[test]
fn the_schema_check_catches_a_wrong_table_or_column() {
    // Guards `schema_problems`: each of these statements must be refused.
    let schema = schema();
    let cases: [(&str, &[&str]); 6] = [
        // A column that does not exist.
        ("SELECT id, last_tss FROM devices WHERE device_key = ?1", &["devices"]),
        // A column of another table.
        ("SELECT id, fire_at FROM devices WHERE device_key = ?1", &["devices"]),
        // A table that does not exist.
        ("SELECT id FROM device WHERE device_key = ?1", &["devices"]),
        // A table the statement was not meant to name.
        ("SELECT id FROM devices WHERE device_key = ?1", &["alert_rules"]),
        // A misspelt column in an upsert tail.
        (
            "INSERT INTO alert_state (rule_id) SELECT ?1 ON CONFLICT (rule_id) DO UPDATE SET stat = excluded.state",
            &["alert_state"],
        ),
        // A misspelt keyword is an unknown word too.
        ("SELEC id FROM devices", &["devices"]),
    ];
    for (sql, tables) in cases {
        assert!(
            !schema_problems(sql, tables, &schema).is_empty(),
            "accepted: {sql}"
        );
    }
    // And a correct one passes.
    assert_eq!(
        schema_problems(DEVICE_SQL, &["devices"], &schema),
        Vec::<String>::new()
    );
}

#[test]
fn statement_placeholders_are_1_to_n_for_the_values_bound() {
    for (name, sql, _, binds) in STATEMENTS {
        let found: BTreeSet<usize> = placeholders(sql).into_iter().collect();
        let expected: BTreeSet<usize> = (1..=binds).collect();
        assert_eq!(found, expected, "{name}");
    }
}

#[test]
fn inserts_give_as_many_values_as_columns_and_every_required_column() {
    let schema = schema();
    for name in [
        "NEW_DEVICE_SQL",
        "SAMPLE_SQL",
        "STATE_SQL",
        "EVENT_SQL",
        "EVENT_UPDATE_SQL",
    ] {
        let (table, columns, values) = insert_parts(find(name));
        assert_eq!(
            columns.len(),
            values.len(),
            "{name}: {columns:?} / {values:?}"
        );
        let given: BTreeSet<String> = columns.iter().cloned().collect();
        assert_eq!(given.len(), columns.len(), "{name}: a column twice");
        let absent: Vec<&String> = schema[&table].required.difference(&given).collect();
        assert!(
            absent.is_empty(),
            "{name}: required columns not given: {absent:?}"
        );
    }
}

#[test]
fn on_conflict_targets_are_keys_of_the_table() {
    // SQLite refuses an ON CONFLICT target that is not a PRIMARY KEY or UNIQUE.
    let schema = schema();
    for name in ["NEW_DEVICE_SQL", "SAMPLE_SQL", "STATE_SQL"] {
        let sql = find(name);
        let (table, ..) = insert_parts(sql);
        let target = sql
            .split_once("ON CONFLICT (")
            .and_then(|(_, rest)| rest.split_once(')'))
            .unwrap_or_else(|| panic!("{name}: no ON CONFLICT target"))
            .0;
        let target: Vec<String> = target.split(',').map(|c| c.trim().to_owned()).collect();
        assert!(
            schema[&table].keys.contains(&target),
            "{name}: ({target:?}) is not a key of {table}: {:?}",
            schema[&table].keys
        );
    }
}
