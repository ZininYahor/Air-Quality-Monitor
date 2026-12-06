//! Native tests for the row conversions of `db`: `RuleRow::into_rule`,
//! `StateRow::into_state`, `EventRow::into_event`, and the column lists
//! against `migrations/0001_init.sql`.

use std::collections::BTreeSet;

use aqm_model::{AlertState, EventKind, NewEvent, Op, Priority, Rule, RuleKind, RuleState};
use aqm_worker::db::{
    EventRow, KeyedState, RuleRow, StateRow, StoredEvent, EVENT_COLUMNS, RULE_COLUMNS,
    STATE_COLUMNS,
};
use serde::de::{self, Deserialize, Deserializer, Visitor};

// ---------------------------------------------------------------------------
// Row builders
// ---------------------------------------------------------------------------

fn rule_row() -> RuleRow {
    RuleRow {
        id: 7,
        device_id: Some(3),
        kind: "threshold".to_string(),
        metric: Some("pm2_5_mass".to_string()),
        op: Some("gt".to_string()),
        fire_at: Some(35.5),
        clear_at: Some(30.0),
        hold_s: 600,
        title: "PM2.5 высокий".to_string(),
        priority: "high".to_string(),
        enabled: 1,
        updated_at: 1_700_000_123,
    }
}

fn null_rule_row() -> RuleRow {
    RuleRow {
        id: 1,
        device_id: None,
        kind: "offline".to_string(),
        metric: None,
        op: None,
        fire_at: None,
        clear_at: None,
        hold_s: 300,
        title: "offline".to_string(),
        priority: "normal".to_string(),
        enabled: 0,
        updated_at: 5,
    }
}

fn state_row() -> StateRow {
    StateRow {
        rule_id: 4,
        device_id: 2,
        state: "firing".to_string(),
        since: 1_700_000_000,
        value: Some(41.25),
        fired_at: Some(1_699_999_000),
    }
}

fn event_row() -> EventRow {
    EventRow {
        id: 99,
        kind: "fired".to_string(),
        ts: 1_700_000_500,
        value: Some(51.0),
        title: "PM2.5 высокий".to_string(),
        message: "PM2.5 51 µg/m³".to_string(),
        priority: "high".to_string(),
    }
}

// ---------------------------------------------------------------------------
// RuleRow::into_rule
// ---------------------------------------------------------------------------

#[test]
fn rule_values_pass_through() {
    let rule = rule_row().into_rule().unwrap();
    assert_eq!(
        rule,
        Rule {
            id: 7,
            device_id: Some(3),
            kind: RuleKind::Threshold,
            metric: Some("pm2_5_mass".to_string()),
            op: Some(Op::Gt),
            fire_at: Some(35.5),
            clear_at: Some(30.0),
            hold_s: 600,
            title: "PM2.5 высокий".to_string(),
            priority: Priority::High,
            enabled: true,
            updated_at: 1_700_000_123,
        }
    );
}

#[test]
fn rule_null_options_stay_none() {
    let rule = null_rule_row().into_rule().unwrap();
    assert_eq!(
        rule,
        Rule {
            id: 1,
            device_id: None,
            kind: RuleKind::Offline,
            metric: None,
            op: None,
            fire_at: None,
            clear_at: None,
            hold_s: 300,
            title: "offline".to_string(),
            priority: Priority::Normal,
            enabled: false,
            updated_at: 5,
        }
    );
}

#[test]
fn rule_enabled_maps_zero_and_one() {
    let mut row = rule_row();
    row.enabled = 0;
    assert!(!row.clone().into_rule().unwrap().enabled);
    row.enabled = 1;
    assert!(row.into_rule().unwrap().enabled);
}

#[test]
fn rule_every_kind_spelling_maps() {
    for (text, kind) in [
        ("threshold", RuleKind::Threshold),
        ("offline", RuleKind::Offline),
        ("missing", RuleKind::Missing),
    ] {
        let mut row = rule_row();
        row.kind = text.to_string();
        assert_eq!(row.into_rule().unwrap().kind, kind, "{text}");
    }
}

#[test]
fn rule_every_op_spelling_maps() {
    for (text, op) in [("gt", Op::Gt), ("lt", Op::Lt)] {
        let mut row = rule_row();
        row.op = Some(text.to_string());
        assert_eq!(row.into_rule().unwrap().op, Some(op), "{text}");
    }
}

#[test]
fn rule_every_priority_spelling_maps() {
    for (text, priority) in [
        ("quiet", Priority::Quiet),
        ("normal", Priority::Normal),
        ("high", Priority::High),
    ] {
        let mut row = rule_row();
        row.priority = text.to_string();
        assert_eq!(row.into_rule().unwrap().priority, priority, "{text}");
    }
}

#[test]
fn rule_unknown_kind_names_the_column() {
    for bad in [
        "bogus",
        "",
        "Threshold",
        "THRESHOLD",
        " threshold",
        "threshold ",
    ] {
        let mut row = rule_row();
        row.kind = bad.to_string();
        let err = row.into_rule().unwrap_err();
        assert!(err.contains("alert_rules.kind"), "{bad:?}: {err}");
        assert!(err.contains(&format!("{bad:?}")), "{bad:?}: {err}");
    }
}

#[test]
fn rule_unknown_op_names_the_column() {
    for bad in ["eq", "", "GT", "ge", ">"] {
        let mut row = rule_row();
        row.op = Some(bad.to_string());
        let err = row.into_rule().unwrap_err();
        assert!(err.contains("alert_rules.op"), "{bad:?}: {err}");
    }
}

#[test]
fn rule_unknown_priority_names_the_column() {
    for bad in ["urgent", "", "High", "emergency"] {
        let mut row = rule_row();
        row.priority = bad.to_string();
        let err = row.into_rule().unwrap_err();
        assert!(err.contains("alert_rules.priority"), "{bad:?}: {err}");
    }
}

// ---------------------------------------------------------------------------
// StateRow::into_state
// ---------------------------------------------------------------------------

#[test]
fn state_values_pass_through() {
    assert_eq!(
        state_row().into_state().unwrap(),
        KeyedState {
            rule_id: 4,
            device_id: 2,
            state: RuleState {
                state: AlertState::Firing,
                since: 1_700_000_000,
                value: Some(41.25),
                fired_at: Some(1_699_999_000),
            },
        }
    );
}

#[test]
fn state_null_options_stay_none() {
    let mut row = state_row();
    row.state = "ok".to_string();
    row.value = None;
    row.fired_at = None;
    let keyed = row.into_state().unwrap();
    assert_eq!(keyed.state.state, AlertState::Ok);
    assert_eq!(keyed.state.value, None);
    assert_eq!(keyed.state.fired_at, None);
    assert_eq!((keyed.rule_id, keyed.device_id), (4, 2));
}

#[test]
fn state_every_spelling_maps() {
    for (text, state) in [
        ("ok", AlertState::Ok),
        ("pending", AlertState::Pending),
        ("firing", AlertState::Firing),
        ("clearing", AlertState::Clearing),
    ] {
        let mut row = state_row();
        row.state = text.to_string();
        assert_eq!(row.into_state().unwrap().state.state, state, "{text}");
    }
}

#[test]
fn state_unknown_text_names_the_column() {
    for bad in ["resolved", "", "OK", "fired"] {
        let mut row = state_row();
        row.state = bad.to_string();
        let err = row.into_state().unwrap_err();
        assert!(err.contains("alert_state.state"), "{bad:?}: {err}");
    }
}

// ---------------------------------------------------------------------------
// EventRow::into_event
// ---------------------------------------------------------------------------

#[test]
fn event_values_pass_through() {
    assert_eq!(
        event_row().into_event().unwrap(),
        StoredEvent {
            id: 99,
            event: NewEvent {
                kind: EventKind::Fired,
                ts: 1_700_000_500,
                value: Some(51.0),
                title: "PM2.5 высокий".to_string(),
                message: "PM2.5 51 µg/m³".to_string(),
                priority: Priority::High,
            },
        }
    );
}

#[test]
fn event_null_value_stays_none() {
    let mut row = event_row();
    row.value = None;
    assert_eq!(row.into_event().unwrap().event.value, None);
}

#[test]
fn event_every_kind_spelling_maps() {
    for (text, kind) in [
        ("fired", EventKind::Fired),
        ("resolved", EventKind::Resolved),
    ] {
        let mut row = event_row();
        row.kind = text.to_string();
        assert_eq!(row.into_event().unwrap().event.kind, kind, "{text}");
    }
}

#[test]
fn event_every_priority_spelling_maps() {
    for (text, priority) in [
        ("quiet", Priority::Quiet),
        ("normal", Priority::Normal),
        ("high", Priority::High),
    ] {
        let mut row = event_row();
        row.priority = text.to_string();
        assert_eq!(row.into_event().unwrap().event.priority, priority, "{text}");
    }
}

#[test]
fn event_unknown_kind_names_the_column() {
    for bad in ["sent", "", "Fired", "firing"] {
        let mut row = event_row();
        row.kind = bad.to_string();
        let err = row.into_event().unwrap_err();
        assert!(err.contains("alert_events.kind"), "{bad:?}: {err}");
    }
}

#[test]
fn event_unknown_priority_names_the_column() {
    for bad in ["urgent", "", "Quiet"] {
        let mut row = event_row();
        row.priority = bad.to_string();
        let err = row.into_event().unwrap_err();
        assert!(err.contains("alert_events.priority"), "{bad:?}: {err}");
    }
}

// ---------------------------------------------------------------------------
// Deserialising a row the way D1 returns it
// ---------------------------------------------------------------------------

#[test]
fn rows_deserialize_from_d1_style_json() {
    // D1 returns integer-valued REALs as plain numbers and NULL as null.
    let rule: RuleRow = serde_json::from_str(
        r#"{"id":7,"device_id":null,"kind":"threshold","metric":"pm2_5_mass","op":"lt",
            "fire_at":35,"clear_at":null,"hold_s":600,"title":"t","priority":"quiet",
            "enabled":1,"updated_at":10}"#,
    )
    .unwrap();
    let rule = rule.into_rule().unwrap();
    assert_eq!(rule.device_id, None);
    assert_eq!(rule.fire_at, Some(35.0));
    assert_eq!(rule.clear_at, None);
    assert_eq!(rule.op, Some(Op::Lt));
    assert!(rule.enabled);

    let state: StateRow = serde_json::from_str(
        r#"{"rule_id":1,"device_id":2,"state":"pending","since":3,"value":null,"fired_at":null}"#,
    )
    .unwrap();
    assert_eq!(state.into_state().unwrap().state.state, AlertState::Pending);

    let event: EventRow = serde_json::from_str(
        r#"{"id":1,"kind":"resolved","ts":2,"value":12,"title":"t","message":"m","priority":"quiet"}"#,
    )
    .unwrap();
    let event = event.into_event().unwrap();
    assert_eq!(event.event.kind, EventKind::Resolved);
    assert_eq!(event.event.value, Some(12.0));
}

// ---------------------------------------------------------------------------
// RULE_COLUMNS / STATE_COLUMNS / EVENT_COLUMNS against the schema
// ---------------------------------------------------------------------------

/// The text of `migrations/0001_init.sql`.
fn schema() -> String {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations/0001_init.sql");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Column names of `CREATE TABLE <table> (...)`: the first word of each
/// column line. Comments, table constraints and continuation lines are skipped.
fn table_columns(sql: &str, table: &str) -> BTreeSet<String> {
    let header = format!("CREATE TABLE {table} (");
    let mut lines = sql.lines().skip_while(|line| line.trim() != header);
    assert!(
        lines.next().is_some(),
        "table {table} not found in the schema"
    );
    let mut columns = BTreeSet::new();
    for line in lines {
        let line = line.split("--").next().unwrap_or("").trim();
        if line.starts_with(')') {
            return columns;
        }
        let Some(word) = line.split_whitespace().next() else {
            continue;
        };
        let word = word.trim_end_matches(',');
        let is_name = word.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        let is_keyword = ["PRIMARY", "FOREIGN", "UNIQUE", "CHECK", "CONSTRAINT"]
            .iter()
            .any(|k| word.eq_ignore_ascii_case(k));
        if is_name && !is_keyword {
            columns.insert(word.to_string());
        }
    }
    panic!("table {table} is not closed in the schema");
}

/// Names in a column list such as `"id, kind, ts"`, in order.
fn listed(columns: &str) -> Vec<String> {
    columns.split(',').map(|c| c.trim().to_string()).collect()
}

/// Field names a `Deserialize` struct asks for, read from its
/// `deserialize_struct` call (the probe never builds a value).
fn struct_fields<'de, T: Deserialize<'de>>() -> BTreeSet<String> {
    match T::deserialize(FieldProbe) {
        Ok(_) => panic!("probe cannot build a value"),
        Err(e) => e.to_string().split(',').map(str::to_string).collect(),
    }
}

struct FieldProbe;

impl<'de> Deserializer<'de> for FieldProbe {
    type Error = de::value::Error;

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        fields: &'static [&'static str],
        _visitor: V,
    ) -> Result<V::Value, Self::Error> {
        Err(de::Error::custom(fields.join(",")))
    }

    fn deserialize_any<V: Visitor<'de>>(self, _visitor: V) -> Result<V::Value, Self::Error> {
        Err(de::Error::custom("not a struct"))
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes
        byte_buf option unit unit_struct newtype_struct seq tuple tuple_struct map enum
        identifier ignored_any
    }
}

fn check_columns(table: &str, columns: &str, fields: BTreeSet<String>) {
    let sql = schema();
    let in_table = table_columns(&sql, table);
    let names = listed(columns);
    let unique: BTreeSet<String> = names.iter().cloned().collect();
    assert_eq!(
        names.len(),
        unique.len(),
        "{table}: duplicate in {columns:?}"
    );
    for name in &names {
        assert!(!name.is_empty(), "{table}: empty name in {columns:?}");
        assert!(
            in_table.contains(name),
            "{table}: column {name:?} is not in the schema ({in_table:?})"
        );
    }
    assert_eq!(
        unique, fields,
        "{table}: column list and row struct fields differ"
    );
}

#[test]
fn schema_parser_finds_the_columns() {
    // Guards the helper above: a parser that finds nothing would pass every check.
    let sql = schema();
    let rules = table_columns(&sql, "alert_rules");
    for name in [
        "id",
        "device_id",
        "kind",
        "metric",
        "op",
        "fire_at",
        "clear_at",
        "hold_s",
        "title",
        "priority",
        "enabled",
        "updated_at",
    ] {
        assert!(rules.contains(name), "alert_rules.{name}");
    }
    assert_eq!(rules.len(), 12, "{rules:?}");
    assert_eq!(table_columns(&sql, "alert_state").len(), 6);
    assert_eq!(table_columns(&sql, "alert_events").len(), 12);
    assert!(!rules.contains("CHECK"));
}

#[test]
fn rule_columns_match_the_schema_and_the_struct() {
    check_columns("alert_rules", RULE_COLUMNS, struct_fields::<RuleRow>());
}

#[test]
fn state_columns_match_the_schema_and_the_struct() {
    check_columns("alert_state", STATE_COLUMNS, struct_fields::<StateRow>());
}

#[test]
fn event_columns_match_the_schema_and_the_struct() {
    check_columns("alert_events", EVENT_COLUMNS, struct_fields::<EventRow>());
}
