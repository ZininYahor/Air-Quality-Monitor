//! `validate`: what a rule must look like before it is stored.

mod common;

use aqm_alerts::{
    validate, MAX_HOLD_S, MAX_MISSING_HOLD_S, MIN_SCHEDULED_HOLD_S, RULE_TITLE_MAX_CHARS,
};
use aqm_model::{Op, RuleInput, METRICS};
use common::*;

/// The error of an input that must be refused.
fn err(input: &RuleInput) -> String {
    validate(input).expect_err("the rule must be refused")
}

/// The input must be refused with an error that starts `field:`.
#[track_caller]
fn assert_refused(input: &RuleInput, field: &str) {
    let e = err(input);
    assert!(
        e.starts_with(&format!("{field}:")),
        "expected an error starting `{field}:`, got `{e}`"
    );
}

#[test]
fn limits_are_the_documented_ones() {
    assert_eq!(MAX_HOLD_S, 604_800);
    assert_eq!(MAX_MISSING_HOLD_S, 3600);
    assert_eq!(MIN_SCHEDULED_HOLD_S, 150);
    assert_eq!(RULE_TITLE_MAX_CHARS, 242);
}

#[test]
fn valid_rules_of_every_kind_pass() {
    assert_eq!(validate(&threshold_input()), Ok(()));
    assert_eq!(validate(&offline_input()), Ok(()));
    assert_eq!(validate(&missing_input()), Ok(()));
}

// ---------------------------------------------------------------------------
// Title
// ---------------------------------------------------------------------------

#[test]
fn blank_title_is_refused() {
    for title in ["", " ", "   ", "\u{2003}"] {
        let input = RuleInput {
            title: title.into(),
            ..threshold_input()
        };
        assert_refused(&input, "title");
    }
}

#[test]
fn title_with_a_line_break_or_tab_is_refused() {
    for title in [
        "PM2.5\nвысокий",
        "PM2.5\tвысокий",
        "PM2.5 высокий\n",
        "\tPM2.5",
        "a\r\nb",
    ] {
        let input = RuleInput {
            title: title.into(),
            ..threshold_input()
        };
        assert_refused(&input, "title");
    }
}

#[test]
fn title_length_is_counted_in_characters() {
    for ch in ["x", "ж", "\u{1F525}"] {
        let ok = RuleInput {
            title: ch.repeat(242),
            ..threshold_input()
        };
        assert_eq!(validate(&ok), Ok(()), "242 x {ch}");

        let long = RuleInput {
            title: ch.repeat(243),
            ..threshold_input()
        };
        assert_refused(&long, "title");
    }
    // A mixed title right at the limit.
    let mixed = format!("{}{}{}", "я".repeat(100), micro(), "z".repeat(141));
    assert_eq!(mixed.chars().count(), 242);
    let input = RuleInput {
        title: mixed,
        ..threshold_input()
    };
    assert_eq!(validate(&input), Ok(()));
}

#[test]
fn title_is_checked_for_every_kind() {
    for base in [threshold_input(), offline_input(), missing_input()] {
        let blank = RuleInput {
            title: " ".into(),
            ..base.clone()
        };
        assert_refused(&blank, "title");
        let long = RuleInput {
            title: "ж".repeat(243),
            ..base.clone()
        };
        assert_refused(&long, "title");
    }
}

// ---------------------------------------------------------------------------
// Device
// ---------------------------------------------------------------------------

#[test]
fn empty_or_blank_device_is_refused() {
    for device in ["", " ", "  ", "\t"] {
        let input = RuleInput {
            device: Some(device.into()),
            ..threshold_input()
        };
        assert_refused(&input, "device");
    }
}

#[test]
fn null_or_named_device_is_fine() {
    assert_eq!(
        validate(&RuleInput {
            device: None,
            ..threshold_input()
        }),
        Ok(())
    );
    let named = RuleInput {
        device: Some("kitchen".into()),
        ..threshold_input()
    };
    assert_eq!(validate(&named), Ok(()));
}

// ---------------------------------------------------------------------------
// Threshold
// ---------------------------------------------------------------------------

#[test]
fn threshold_needs_metric_op_and_fire_at() {
    assert_refused(
        &RuleInput {
            metric: None,
            ..threshold_input()
        },
        "metric",
    );
    assert_refused(
        &RuleInput {
            op: None,
            ..threshold_input()
        },
        "op",
    );
    assert_refused(
        &RuleInput {
            fire_at: None,
            ..threshold_input()
        },
        "fire_at",
    );
}

#[test]
fn threshold_with_an_unknown_metric_lists_the_valid_ones() {
    for name in ["pm25", "", "PM2_5_MASS", "pm2_5_mass "] {
        let input = RuleInput {
            metric: Some(name.into()),
            ..threshold_input()
        };
        let e = err(&input);
        assert!(e.starts_with("metric:"), "{e}");
        for valid in METRICS {
            assert!(e.contains(valid), "`{valid}` is not listed in `{e}`");
        }
    }
}

#[test]
fn threshold_accepts_every_known_metric() {
    for metric in METRICS {
        let input = RuleInput {
            metric: Some(metric.into()),
            ..threshold_input()
        };
        assert_eq!(validate(&input), Ok(()), "{metric}");
    }
}

#[test]
fn threshold_needs_finite_numbers() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_refused(
            &RuleInput {
                fire_at: Some(bad),
                ..threshold_input()
            },
            "fire_at",
        );
        assert_refused(
            &RuleInput {
                clear_at: Some(bad),
                ..threshold_input()
            },
            "clear_at",
        );
        // Also for lt, and without the other threshold.
        let lt = RuleInput {
            op: Some(Op::Lt),
            fire_at: Some(10.0),
            clear_at: None,
            ..threshold_input()
        };
        assert_refused(
            &RuleInput {
                fire_at: Some(bad),
                ..lt.clone()
            },
            "fire_at",
        );
        assert_refused(
            &RuleInput {
                clear_at: Some(bad),
                ..lt
            },
            "clear_at",
        );
    }
}

#[test]
fn gt_clear_at_must_not_be_above_fire_at() {
    let gt = |clear_at| RuleInput {
        op: Some(Op::Gt),
        fire_at: Some(35.0),
        clear_at,
        ..threshold_input()
    };
    assert_refused(&gt(Some(35.5)), "clear_at");
    assert_refused(&gt(Some(40.0)), "clear_at");
    assert_eq!(validate(&gt(Some(35.0))), Ok(()));
    assert_eq!(validate(&gt(Some(25.0))), Ok(()));
    assert_eq!(validate(&gt(Some(-100.0))), Ok(()));
    assert_eq!(validate(&gt(None)), Ok(()));
}

#[test]
fn lt_clear_at_must_not_be_below_fire_at() {
    let lt = |clear_at| RuleInput {
        op: Some(Op::Lt),
        fire_at: Some(10.0),
        clear_at,
        ..threshold_input()
    };
    assert_refused(&lt(Some(9.5)), "clear_at");
    assert_refused(&lt(Some(0.0)), "clear_at");
    assert_eq!(validate(&lt(Some(10.0))), Ok(()));
    assert_eq!(validate(&lt(Some(15.0))), Ok(()));
    assert_eq!(validate(&lt(Some(1000.0))), Ok(()));
    assert_eq!(validate(&lt(None)), Ok(()));
}

#[test]
fn negative_thresholds_are_compared_numerically() {
    let gt = RuleInput {
        op: Some(Op::Gt),
        fire_at: Some(-5.0),
        clear_at: Some(-3.0),
        ..threshold_input()
    };
    assert_refused(&gt, "clear_at");
    let gt_ok = RuleInput {
        clear_at: Some(-8.0),
        ..gt
    };
    assert_eq!(validate(&gt_ok), Ok(()));
}

#[test]
fn threshold_hold_s_runs_from_0_to_one_week() {
    let hold = |hold_s| RuleInput {
        hold_s,
        ..threshold_input()
    };
    assert_refused(&hold(-1), "hold_s");
    assert_refused(&hold(i64::MIN), "hold_s");
    assert_eq!(validate(&hold(0)), Ok(()));
    assert_eq!(validate(&hold(1)), Ok(()));
    assert_eq!(validate(&hold(604_800)), Ok(()));
    assert_refused(&hold(604_801), "hold_s");
    assert_refused(&hold(i64::MAX), "hold_s");
}

// ---------------------------------------------------------------------------
// Offline
// ---------------------------------------------------------------------------

#[test]
fn offline_hold_s_runs_from_150_to_one_week() {
    let hold = |hold_s| RuleInput {
        hold_s,
        ..offline_input()
    };
    for bad in [-1, 0, 60, 149] {
        assert_refused(&hold(bad), "hold_s");
    }
    assert_eq!(validate(&hold(150)), Ok(()));
    assert_eq!(validate(&hold(151)), Ok(()));
    assert_eq!(validate(&hold(604_800)), Ok(()));
    assert_refused(&hold(604_801), "hold_s");
}

#[test]
fn offline_refuses_threshold_fields_and_names_them() {
    assert_refused(
        &RuleInput {
            metric: Some("pm2_5_mass".into()),
            ..offline_input()
        },
        "metric",
    );
    assert_refused(
        &RuleInput {
            op: Some(Op::Gt),
            ..offline_input()
        },
        "op",
    );
    assert_refused(
        &RuleInput {
            fire_at: Some(1.0),
            ..offline_input()
        },
        "fire_at",
    );
    assert_refused(
        &RuleInput {
            clear_at: Some(1.0),
            ..offline_input()
        },
        "clear_at",
    );
}

// ---------------------------------------------------------------------------
// Missing
// ---------------------------------------------------------------------------

#[test]
fn missing_needs_a_known_metric() {
    assert_refused(
        &RuleInput {
            metric: None,
            ..missing_input()
        },
        "metric",
    );
    for name in ["pm25", ""] {
        let input = RuleInput {
            metric: Some(name.into()),
            ..missing_input()
        };
        let e = err(&input);
        assert!(e.starts_with("metric:"), "{e}");
        for valid in METRICS {
            assert!(e.contains(valid), "`{valid}` is not listed in `{e}`");
        }
    }
    for metric in METRICS {
        let input = RuleInput {
            metric: Some(metric.into()),
            ..missing_input()
        };
        assert_eq!(validate(&input), Ok(()), "{metric}");
    }
}

#[test]
fn missing_refuses_op_fire_at_and_clear_at() {
    assert_refused(
        &RuleInput {
            op: Some(Op::Lt),
            ..missing_input()
        },
        "op",
    );
    assert_refused(
        &RuleInput {
            fire_at: Some(1.0),
            ..missing_input()
        },
        "fire_at",
    );
    assert_refused(
        &RuleInput {
            clear_at: Some(1.0),
            ..missing_input()
        },
        "clear_at",
    );
}

#[test]
fn missing_hold_s_runs_from_150_to_one_hour() {
    let hold = |hold_s| RuleInput {
        hold_s,
        ..missing_input()
    };
    for bad in [-1, 0, 60, 149] {
        assert_refused(&hold(bad), "hold_s");
    }
    assert_eq!(validate(&hold(150)), Ok(()));
    assert_eq!(validate(&hold(3599)), Ok(()));
    assert_eq!(validate(&hold(3600)), Ok(()));
    for bad in [3601, 7200, 604_800, 604_801, i64::MAX] {
        assert_refused(&hold(bad), "hold_s");
    }
}

#[test]
fn missing_hold_s_over_an_hour_names_the_limit_and_the_reason() {
    let e = err(&RuleInput {
        hold_s: 3601,
        ..missing_input()
    });
    assert!(
        e.starts_with("hold_s: для правила missing от 150 до 3600 секунд (час), сейчас 3601"),
        "{e}"
    );
    assert!(e.contains("лимит D1"), "{e}");
    assert!(!e.contains("50 секунд"), "{e}");
}

#[test]
fn missing_hold_s_too_short_keeps_the_send_interval_reason() {
    let e = err(&RuleInput {
        hold_s: 149,
        ..missing_input()
    });
    assert!(
        e.starts_with("hold_s: для правила missing от 150 до 3600 секунд (час)"),
        "{e}"
    );
    assert!(e.contains("50 секунд"), "{e}");
    assert!(!e.contains("лимит D1"), "{e}");
}

#[test]
fn the_one_hour_cap_is_for_missing_only() {
    for input in [threshold_input(), offline_input()] {
        for hold_s in [3601, 604_800] {
            let input = RuleInput {
                hold_s,
                ..input.clone()
            };
            assert_eq!(validate(&input), Ok(()), "{input:?}");
        }
        let e = err(&RuleInput {
            hold_s: 604_801,
            ..input
        });
        assert!(e.contains("до 604800 секунд (неделя)"), "{e}");
        assert!(!e.contains("лимит D1"), "{e}");
    }
}
