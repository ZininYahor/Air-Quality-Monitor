//! `applies`: is a rule evaluated for a device.

mod common;

use aqm_alerts::applies;
use aqm_model::{Rule, RuleKind};
use common::*;

#[test]
fn global_rule_applies_to_every_device() {
    let r = pm25_rule();
    assert_eq!(r.device_id, None);
    for device_id in [0, 1, 7, i64::MAX] {
        assert!(applies(&r, device_id), "device {device_id}");
    }
}

#[test]
fn bound_rule_applies_to_its_device_only() {
    let r = Rule {
        device_id: Some(7),
        ..pm25_rule()
    };
    assert!(applies(&r, 7));
    assert!(!applies(&r, 8));
    assert!(!applies(&r, 0));
}

#[test]
fn disabled_rule_applies_to_nobody() {
    for device_id in [None, Some(7)] {
        let r = Rule {
            device_id,
            enabled: false,
            ..pm25_rule()
        };
        assert!(!applies(&r, 7), "{device_id:?}");
        assert!(!applies(&r, 8), "{device_id:?}");
    }
}

#[test]
fn every_kind_follows_the_same_rule() {
    for kind in [RuleKind::Threshold, RuleKind::Offline, RuleKind::Missing] {
        let r = Rule {
            device_id: Some(3),
            ..rule(kind)
        };
        assert!(applies(&r, 3), "{kind:?}");
        assert!(!applies(&r, 4), "{kind:?}");
    }
}
