//! Scope items 1-3: the golden file and the two crate fixtures.

mod common;

use aqm_model::{metric_index, DEFAULT_DEVICE_KEY, METRICS};
use aqm_otlp::{extra_json, parse};
use common::*;

#[test]
fn golden_file_has_eleven_values() {
    let batch = parse(GOLDEN, 1_700_000_000).expect("golden parses");
    assert_eq!(present(&batch), 11);

    let expected = [
        ("temperature_celsius", 23.45),
        ("humidity_percent", 41.2),
        ("pm1_0_mass", 1.23),
        ("pm2_5_mass", 2.34),
        ("pm4_0_mass", 3.45),
        ("pm10_mass", 4.56),
        ("pm0_5_count", 10.1),
        ("pm1_0_count", 12.2),
        ("pm2_5_count", 13.3),
        ("pm10_count", 13.5),
        ("typical_particle_size", 0.62),
    ];
    for (name, want) in expected {
        assert_eq!(value(&batch, name), Some(want), "{name}");
    }
    for absent in [
        "pm4_0_count",
        "sps30_fan_cleaning_age",
        "sps30_device_status",
        "case_fan_speed",
        "wifi_rssi",
        "heap_free",
    ] {
        assert_eq!(value(&batch, absent), None, "{absent}");
    }
}

#[test]
fn golden_file_identity_and_extra() {
    let batch = parse(GOLDEN, 1_700_000_000).expect("golden parses");
    assert_eq!(batch.device_key, "test-device");
    assert_eq!(batch.location.as_deref(), Some("test_room"));
    assert_eq!(batch.firmware.as_deref(), Some("1.0.0"));
    assert_eq!(batch.ts, 1_700_000_000);
    assert!(batch.extra.is_empty());
    assert_eq!(extra_json(&batch), None);
}

#[test]
fn full_fixture_has_every_metric_at_its_index() {
    let batch = parse(FULL, NOW).expect("full packet parses");
    assert_eq!(present(&batch), 17);

    // In METRICS order (the column order), not in the order the device sends.
    let expected: [(&str, f64); 17] = [
        ("temperature_celsius", 23.45),
        ("humidity_percent", 41.2),
        ("pm1_0_mass", 1.23),
        ("pm2_5_mass", 2.34),
        ("pm4_0_mass", 3.45),
        ("pm10_mass", 4.56),
        ("pm0_5_count", 10.1),
        ("pm1_0_count", 12.2),
        ("pm2_5_count", 13.3),
        ("pm4_0_count", 13.4),
        ("pm10_count", 13.5),
        ("typical_particle_size", 0.62),
        ("sps30_fan_cleaning_age", 12.5),
        ("sps30_device_status", 0.0),
        ("case_fan_speed", 1450.0),
        ("wifi_rssi", -61.0),
        ("heap_free", 182344.0),
    ];
    for (i, (name, want)) in expected.iter().enumerate() {
        assert_eq!(METRICS[i], *name, "test table order");
        assert_eq!(metric_index(name), Some(i), "{name}");
        assert_eq!(batch.values[i], Some(*want), "{name}");
    }
}

#[test]
fn full_fixture_sends_case_fan_speed_last_but_it_is_index_14() {
    let text = std::str::from_utf8(FULL).expect("fixture is UTF-8");
    let fan = text.find(r#""name":"case_fan_speed""#).expect("fan metric");
    let heap = text.find(r#""name":"heap_free""#).expect("heap metric");
    let rssi = text.find(r#""name":"wifi_rssi""#).expect("rssi metric");
    assert!(fan > heap && fan > rssi, "the device sends the fan last");

    assert_eq!(metric_index("case_fan_speed"), Some(14));
    let batch = parse(FULL, NOW).unwrap();
    assert_eq!(batch.values[14], Some(1450.0));
    assert_eq!(batch.values[15], Some(-61.0));
    assert_eq!(batch.values[16], Some(182344.0));
}

#[test]
fn full_fixture_identity_and_extra() {
    let batch = parse(FULL, NOW).expect("full packet parses");
    assert_eq!(batch.ts, NOW);
    assert_eq!(batch.device_key, "test-device");
    assert_eq!(batch.location.as_deref(), Some("test_room"));
    assert_eq!(batch.firmware.as_deref(), Some("1.0.0"));
    assert!(batch.extra.is_empty());
    assert_eq!(extra_json(&batch), None);
}

#[test]
fn null_values_fixture() {
    let batch = parse(NULL_VALUES, NOW).expect("null-values packet parses");
    assert_eq!(value(&batch, "temperature_celsius"), None);
    assert_eq!(value(&batch, "humidity_percent"), None);
    assert_eq!(value(&batch, "wifi_rssi"), None);
    assert_eq!(value(&batch, "pm2_5_mass"), Some(2.34));
    assert_eq!(present(&batch), 1, "only pm2_5_mass carries a value");

    assert_eq!(batch.extra, vec![("co2_ppm".to_owned(), 612.0)]);
    assert_eq!(extra_json(&batch).as_deref(), Some(r#"{"co2_ppm":612.0}"#));

    assert_eq!(batch.device_key, DEFAULT_DEVICE_KEY);
    assert_eq!(batch.location, None);
    assert_eq!(batch.firmware.as_deref(), Some("1.0.0"));
    assert_eq!(batch.ts, NOW);
}
