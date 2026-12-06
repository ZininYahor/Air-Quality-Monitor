//! Native tests for the pure part of `pushover`: `classify`, `reason` and
//! `pushover_errors`. Nothing here sends a request.

use aqm_model::SendOutcome;
use aqm_worker::pushover::{classify, pushover_errors, reason};

const ERRORS_BODY: &str =
    r#"{"user":"invalid","errors":["user identifier is invalid"],"status":0}"#;
const ERRORS_TEXT: &str = "user identifier is invalid";

fn refused(status: u16, reason: &str) -> SendOutcome {
    SendOutcome::Refused {
        status: Some(status),
        reason: reason.to_string(),
    }
}

fn failed(status: u16, reason: &str) -> SendOutcome {
    SendOutcome::Failed {
        status: Some(status),
        reason: reason.to_string(),
    }
}

// ---------------------------------------------------------------------------
// classify
// ---------------------------------------------------------------------------

#[test]
fn status_200_is_accepted() {
    assert_eq!(
        classify(200, r#"{"status":1,"request":"abc"}"#),
        SendOutcome::Accepted
    );
    assert_eq!(classify(200, ""), SendOutcome::Accepted);
    assert_eq!(classify(200, "not json"), SendOutcome::Accepted);
}

#[test]
fn client_errors_are_refused_with_the_status_and_reason() {
    for status in [400, 401, 404, 413, 429, 499] {
        assert_eq!(
            classify(status, ERRORS_BODY),
            refused(status, ERRORS_TEXT),
            "status {status}"
        );
    }
}

#[test]
fn every_4xx_is_refused() {
    for status in 400..=499u16 {
        match classify(status, "") {
            SendOutcome::Refused {
                status: Some(s),
                reason,
            } => {
                assert_eq!(s, status);
                assert_eq!(reason, "empty answer");
            }
            other => panic!("{status}: {other:?}"),
        }
    }
}

#[test]
fn server_errors_are_failed_with_the_status_and_reason() {
    for status in [500, 502, 503, 599] {
        assert_eq!(
            classify(status, ERRORS_BODY),
            failed(status, ERRORS_TEXT),
            "status {status}"
        );
    }
}

#[test]
fn every_5xx_is_failed() {
    for status in 500..=599u16 {
        assert!(
            matches!(classify(status, "x"), SendOutcome::Failed { status: Some(s), .. } if s == status),
            "{status}"
        );
    }
}

#[test]
fn other_statuses_are_failed_as_unexpected() {
    // The body is ignored for these.
    for status in [100, 201, 204, 302, 399, 600] {
        assert_eq!(
            classify(status, ERRORS_BODY),
            failed(status, &format!("unexpected HTTP status {status}")),
            "status {status}"
        );
        assert_eq!(
            classify(status, ""),
            failed(status, &format!("unexpected HTTP status {status}")),
            "status {status}, empty body"
        );
    }
}

#[test]
fn classify_uses_the_reason_rules_for_4xx_and_5xx() {
    assert_eq!(
        classify(400, "  bad request  \n"),
        refused(400, "bad request")
    );
    assert_eq!(
        classify(503, "<html>Service Unavailable</html>"),
        failed(503, "<html>Service Unavailable</html>")
    );
    assert_eq!(classify(502, ""), failed(502, "empty answer"));
    assert_eq!(
        classify(429, r#"{"errors":["a","b"]}"#),
        refused(429, "a; b")
    );
}

// ---------------------------------------------------------------------------
// pushover_errors
// ---------------------------------------------------------------------------

#[test]
fn errors_array_is_joined_with_semicolons() {
    assert_eq!(pushover_errors(ERRORS_BODY).as_deref(), Some(ERRORS_TEXT));
    assert_eq!(
        pushover_errors(r#"{"errors":["a","b","c"]}"#).as_deref(),
        Some("a; b; c")
    );
    assert_eq!(
        pushover_errors(r#"{"errors":["ошибка","日本語"]}"#).as_deref(),
        Some("ошибка; 日本語")
    );
}

#[test]
fn errors_skip_non_strings_and_blank_entries() {
    assert_eq!(
        pushover_errors(r#"{"errors":["a",1,null,{"x":1},true,["n"],"b"]}"#).as_deref(),
        Some("a; b")
    );
    assert_eq!(
        pushover_errors(r#"{"errors":["a","","  ","\t\n","b"]}"#).as_deref(),
        Some("a; b")
    );
}

#[test]
fn errors_missing_empty_or_unusable_give_none() {
    for body in [
        r#"{"status":1}"#,
        r#"{"errors":[]}"#,
        r#"{"errors":[1,null,true]}"#,
        r#"{"errors":["","  "]}"#,
        r#"{"errors":"oops"}"#,
        r#"{"errors":null}"#,
        r#"{"errors":{"a":"b"}}"#,
        "[]",
        r#"["errors"]"#,
        "null",
        "42",
        r#""errors""#,
        "not json",
        "",
        "{",
    ] {
        assert_eq!(pushover_errors(body), None, "{body:?}");
    }
}

// ---------------------------------------------------------------------------
// reason
// ---------------------------------------------------------------------------

#[test]
fn reason_prefers_the_errors_array() {
    assert_eq!(reason(ERRORS_BODY), ERRORS_TEXT);
    assert_eq!(reason(r#"{"errors":["a","b"],"status":0}"#), "a; b");
    assert_eq!(reason(r#"{"errors":["a",1,"  ","b"]}"#), "a; b");
}

#[test]
fn reason_without_usable_errors_is_the_trimmed_body() {
    assert_eq!(reason(r#"{"status":1}"#), r#"{"status":1}"#);
    assert_eq!(reason(r#"{"errors":[]}"#), r#"{"errors":[]}"#);
    assert_eq!(reason(r#"  {"errors":[1,""]}  "#), r#"{"errors":[1,""]}"#);
    assert_eq!(reason(r#"{"errors":"oops"}"#), r#"{"errors":"oops"}"#);
    assert_eq!(reason("  plain text \n"), "plain text");
    assert_eq!(
        reason("\t<html>Bad Gateway</html>\r\n"),
        "<html>Bad Gateway</html>"
    );
    assert_eq!(reason("[1,2]"), "[1,2]");
    assert_eq!(reason("не json"), "не json");
}

#[test]
fn reason_for_an_empty_body_is_a_fixed_text() {
    assert_eq!(reason(""), "empty answer");
    assert_eq!(reason("   "), "empty answer");
    assert_eq!(reason("\n\t \r\n"), "empty answer");
}

#[test]
fn reason_keeps_up_to_500_characters() {
    for n in [1, 499, 500] {
        let body = "a".repeat(n);
        assert_eq!(reason(&body), body, "{n} chars");
    }
}

#[test]
fn reason_cuts_long_ascii_at_500_characters_and_adds_an_ellipsis() {
    let out = reason(&"a".repeat(501));
    assert_eq!(out, format!("{}…", "a".repeat(500)));

    let out = reason(&"x".repeat(100_000));
    assert_eq!(out.chars().count(), 501);
    assert!(out.ends_with('…'));
}

#[test]
fn reason_cuts_cyrillic_on_a_character_boundary() {
    // 2 bytes per character: a cut at byte 500 would split a character.
    let body = "ж".repeat(600);
    let out = reason(&body);
    assert_eq!(out, format!("{}…", "ж".repeat(500)));
    assert_eq!(out.chars().count(), 501);

    // Exactly 500 characters (1000 bytes) are kept whole.
    let body = "ж".repeat(500);
    assert_eq!(reason(&body), body);
    // 501 characters are cut.
    assert_eq!(reason(&"ж".repeat(501)), format!("{}…", "ж".repeat(500)));
}

#[test]
fn reason_cuts_emoji_on_a_character_boundary() {
    // 4 bytes per character.
    let body = "😀".repeat(600);
    let out = reason(&body);
    assert_eq!(out, format!("{}…", "😀".repeat(500)));
    assert_eq!(out.chars().count(), 501);

    let body = "😀".repeat(500);
    assert_eq!(reason(&body), body);
}

#[test]
fn reason_cuts_mixed_width_text_without_panicking() {
    // An odd byte offset for every possible cut position.
    for prefix in 0..4 {
        let body = format!("{}{}", "a".repeat(prefix), "жё😀日".repeat(300));
        let out = reason(&body);
        assert_eq!(out.chars().count(), 501, "prefix {prefix}");
        assert!(out.ends_with('…'));
        let kept: String = body.chars().take(500).collect();
        assert_eq!(out, format!("{kept}…"));
    }
}

#[test]
fn reason_trims_before_it_counts() {
    let body = format!("   {}   ", "ж".repeat(500));
    assert_eq!(reason(&body), "ж".repeat(500));
    let body = format!("\n{}\n", "ж".repeat(501));
    assert_eq!(reason(&body), format!("{}…", "ж".repeat(500)));
}

#[test]
fn reason_cuts_a_long_errors_list_too() {
    let body = format!(
        r#"{{"errors":["{}","{}"]}}"#,
        "ж".repeat(300),
        "😀".repeat(300)
    );
    let out = reason(&body);
    // 300 + "; " + 198 emoji = 500 characters, then the ellipsis.
    assert_eq!(out, format!("{}; {}…", "ж".repeat(300), "😀".repeat(198)));
    assert_eq!(out.chars().count(), 501);
}
