//! `pushover_message`: length limits by characters, empty messages, priority, time.

mod common;

use aqm_alerts::{
    pushover_message, step_threshold, PUSHOVER_MESSAGE_MAX_CHARS, PUSHOVER_TITLE_MAX_CHARS,
    RESOLVED_SUFFIX, RULE_TITLE_MAX_CHARS,
};
use aqm_model::{EventKind, NewEvent, Priority, Rule};
use common::*;

const ELLIPSIS: char = '…';
const EMOJI: char = '\u{1F525}';

fn event(title: &str, message: &str) -> NewEvent {
    NewEvent {
        kind: EventKind::Fired,
        ts: T0,
        value: None,
        title: title.into(),
        message: message.into(),
        priority: Priority::Normal,
    }
}

/// `n` characters of one kind each: Cyrillic, the micro sign, an emoji, ASCII,
/// then all of them in turn (1, 2, 2, 4 and 1 byte long).
fn texts(n: usize) -> Vec<(&'static str, String)> {
    let mixed = ['ж', micro(), EMOJI, 'a', 'Я'];
    vec![
        ("cyrillic", "ж".repeat(n)),
        ("micro", micro().to_string().repeat(n)),
        ("emoji", EMOJI.to_string().repeat(n)),
        ("ascii", "a".repeat(n)),
        ("mixed", mixed.iter().cycle().take(n).collect()),
    ]
}

/// What a limit of `max` must do to `text`.
fn assert_limited(text: &str, got: &str, max: usize, what: &str) {
    let len = text.chars().count();
    if len <= max {
        assert_eq!(got, text, "{what}: fits, so unchanged ({len} chars)");
        return;
    }
    assert_eq!(
        got.chars().count(),
        max,
        "{what}: cut to the limit ({len} chars)"
    );
    let kept = got
        .strip_suffix(ELLIPSIS)
        .unwrap_or_else(|| panic!("{what}: no ellipsis"));
    // The kept part is a prefix of whole characters: the cut never splits one.
    let prefix: String = text.chars().take(max - 1).collect();
    assert_eq!(kept, prefix, "{what}: kept part");
}

#[test]
fn title_limit_is_250_characters() {
    assert_eq!(PUSHOVER_TITLE_MAX_CHARS, 250);
    for len in [1, 249, 250, 251, 252, 400] {
        for (what, title) in texts(len) {
            let got = pushover_message(&event(&title, "m"));
            assert_limited(&title, &got.title, 250, &format!("title {what} {len}"));
        }
    }
}

#[test]
fn message_limit_is_1024_characters() {
    assert_eq!(PUSHOVER_MESSAGE_MAX_CHARS, 1024);
    for len in [1, 1023, 1024, 1025, 1026, 3000] {
        for (what, message) in texts(len) {
            let got = pushover_message(&event("t", &message));
            assert_limited(
                &message,
                &got.message,
                1024,
                &format!("message {what} {len}"),
            );
        }
    }
}

#[test]
fn exact_limits_are_not_cut_and_one_over_is() {
    let title = "ж".repeat(250);
    let message = micro().to_string().repeat(1024);
    let got = pushover_message(&event(&title, &message));
    assert_eq!(got.title, title);
    assert_eq!(got.message.chars().count(), 1024);
    assert!(!got.message.ends_with(ELLIPSIS));

    let message = micro().to_string().repeat(1025);
    let got = pushover_message(&event(&"ж".repeat(251), &message));
    assert_eq!(got.title, format!("{}{ELLIPSIS}", "ж".repeat(249)));
    assert_eq!(got.message.chars().count(), 1024);
    assert!(got.message.ends_with(ELLIPSIS));
}

#[test]
fn limits_count_characters_not_bytes() {
    // 250 emoji are 1000 bytes and 1024 emoji are 4096 bytes: still within the limits.
    let title = EMOJI.to_string().repeat(250);
    let message = EMOJI.to_string().repeat(1024);
    let got = pushover_message(&event(&title, &message));
    assert_eq!(got.title, title);
    assert_eq!(got.message, message);
}

#[test]
fn the_cut_never_splits_a_character() {
    type Cut = fn(&str) -> String;
    let cuts: [(usize, Cut); 2] = [
        (250, |t| pushover_message(&event(t, "m")).title),
        (1024, |t| pushover_message(&event("t", t)).message),
    ];
    for (limit, cut) in cuts {
        let pad = "a".repeat(limit - 2);

        // A 4-byte character is the last one kept; the next two are dropped.
        let text = format!("{pad}{EMOJI}{EMOJI}{EMOJI}");
        assert_eq!(
            cut(&text),
            format!("{pad}{EMOJI}{ELLIPSIS}"),
            "limit {limit}"
        );

        // A 2-byte letter is the last one kept; a 2-byte sign and an emoji are dropped.
        let text = format!("{pad}ж{}{EMOJI}", micro());
        assert_eq!(cut(&text), format!("{pad}ж{ELLIPSIS}"), "limit {limit}");

        // Nothing but 4-byte characters, one over the limit.
        let text = EMOJI.to_string().repeat(limit + 1);
        let want = format!("{}{ELLIPSIS}", EMOJI.to_string().repeat(limit - 1));
        assert_eq!(cut(&text), want, "limit {limit}");
    }
}

#[test]
fn short_title_and_message_are_kept_as_they_are() {
    let micro_text = format!("48,2 {}, держится 5 минут", unit("pm2_5_mass"));
    let got = pushover_message(&event("PM2.5 высокий", &micro_text));
    assert_eq!(got.title, "PM2.5 высокий");
    assert_eq!(got.message, micro_text);
}

#[test]
fn empty_or_blank_message_uses_the_title() {
    for message in ["", " ", "   ", "\n", "\t \n"] {
        let got = pushover_message(&event("PM2.5 высокий: прошло", message));
        assert_eq!(got.message, "PM2.5 высокий: прошло", "{message:?}");
        assert_eq!(got.title, "PM2.5 высокий: прошло");
    }
}

#[test]
fn blank_message_uses_the_whole_title_even_where_the_title_is_cut() {
    // The title is cut to 250 for the title field; the message field has room for more.
    let title = "ж".repeat(300);
    let got = pushover_message(&event(&title, "  "));
    assert_eq!(got.title.chars().count(), 250);
    assert_eq!(got.message, title);
}

#[test]
fn priority_maps_to_pushover_values() {
    for (priority, want) in [
        (Priority::Quiet, -1),
        (Priority::Normal, 0),
        (Priority::High, 1),
    ] {
        for kind in [EventKind::Fired, EventKind::Resolved] {
            let ev = NewEvent {
                priority,
                kind,
                ..event("t", "m")
            };
            assert_eq!(
                pushover_message(&ev).priority,
                want,
                "{priority:?} {kind:?}"
            );
        }
    }
}

#[test]
fn timestamp_is_the_event_time() {
    for ts in [0, T0, T0 + 12_345, -1] {
        let ev = NewEvent {
            ts,
            ..event("t", "m")
        };
        assert_eq!(pushover_message(&ev).timestamp, ts);
    }
}

#[test]
fn longest_allowed_rule_title_fits_the_resolved_notification() {
    assert_eq!(
        RULE_TITLE_MAX_CHARS + RESOLVED_SUFFIX.chars().count(),
        PUSHOVER_TITLE_MAX_CHARS
    );
    // A rule with the longest accepted title, Cyrillic: the resolved title is 250
    // characters and reaches Pushover whole.
    let title: String = "ж".repeat(RULE_TITLE_MAX_CHARS);
    let r = Rule {
        title: title.clone(),
        hold_s: 0,
        priority: Priority::High,
        ..pm25_rule()
    };
    let fired = step_threshold(&r, None, Some(40.0), T0);
    let resolved = step_threshold(&r, fired.state.as_ref(), Some(20.0), T0 + 600);

    let ev = resolved.event.as_ref().expect("resolved event");
    assert_eq!(ev.title.chars().count(), PUSHOVER_TITLE_MAX_CHARS);
    let got = pushover_message(ev);
    assert_eq!(got.title, ev.title);
    assert_eq!(got.priority, -1);
    assert_eq!(got.timestamp, T0 + 600);
    assert!(got.title.ends_with(RESOLVED_SUFFIX));

    // The fired event of the same rule, loud.
    let fired_ev = fired.event.as_ref().expect("fired event");
    let got = pushover_message(fired_ev);
    assert_eq!(got.title, title);
    assert_eq!(got.priority, 1);
    assert_eq!(got.timestamp, T0);
}
