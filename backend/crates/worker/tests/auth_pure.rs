//! Native tests for the pure part of `auth`: `allows`, `basic_password`,
//! `bearer_token`, `secret_matches` and `Access::challenge`.

use std::collections::HashMap;

use aqm_worker::auth::{
    allows, basic_password, bearer_token, secret_matches, Access, ADMIN_TOKEN, INGEST_PASSWORD,
    READ_TOKEN,
};
use base64::Engine as _;

const DEVICE_PW: &str = "dev-pass";
const READ: &str = "read-token";
const ADMIN: &str = "admin-token";

/// A secret lookup over a small map, like `env.secret(name)`.
fn secrets(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    move |name| map.get(name).cloned()
}

/// All three secrets set.
fn full() -> impl Fn(&str) -> Option<String> {
    secrets(&[
        (INGEST_PASSWORD, DEVICE_PW),
        (READ_TOKEN, READ),
        (ADMIN_TOKEN, ADMIN),
    ])
}

fn b64(raw: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(raw)
}

/// `Basic base64(user:password)`.
fn basic(credentials: &str) -> String {
    format!("Basic {}", b64(credentials.as_bytes()))
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

fn device(header: Option<&str>, secret: impl Fn(&str) -> Option<String>) -> bool {
    allows(Access::Device, header, secret)
}

fn read(header: Option<&str>, secret: impl Fn(&str) -> Option<String>) -> bool {
    allows(Access::Read, header, secret)
}

fn admin(header: Option<&str>, secret: impl Fn(&str) -> Option<String>) -> bool {
    allows(Access::Admin, header, secret)
}

// ---------------------------------------------------------------------------
// Device (Basic, password only)
// ---------------------------------------------------------------------------

#[test]
fn device_right_password_with_any_user() {
    for user in ["device", "esp32", "anything at all", "юзер", "x"] {
        let header = basic(&format!("{user}:{DEVICE_PW}"));
        assert!(device(Some(&header), full()), "user {user:?}");
    }
}

#[test]
fn device_right_password_with_empty_user() {
    let header = basic(&format!(":{DEVICE_PW}"));
    assert!(device(Some(&header), full()));
}

#[test]
fn device_wrong_password() {
    for password in ["wrong", "dev-pas", "dev-pass1", "Dev-Pass", " dev-pass"] {
        let header = basic(&format!("device:{password}"));
        assert!(!device(Some(&header), full()), "password {password:?}");
    }
}

#[test]
fn device_empty_password() {
    assert!(!device(Some(&basic("device:")), full()));
}

#[test]
fn device_no_colon() {
    assert!(!device(Some(&basic("devicedev-pass")), full()));
    assert!(!device(Some(&basic("")), full()));
}

#[test]
fn device_invalid_base64() {
    for header in [
        "Basic !!!not-base64!!!",
        "Basic ====",
        "Basic ZGV2aWNlOmRldi1wYXNz\u{0}",
        "Basic dev ice",
    ] {
        assert!(!device(Some(header), full()), "{header:?}");
    }
}

#[test]
fn device_only_a_colon() {
    // "Og==" is base64 of ":": empty user and empty password.
    assert_eq!(b64(b":"), "Og==");
    assert!(!device(Some("Basic Og=="), full()));
}

#[test]
fn device_password_with_colon_is_split_at_the_first_colon() {
    let secret = secrets(&[(INGEST_PASSWORD, "pa:ss:word")]);
    assert!(device(Some(&basic("device:pa:ss:word")), &secret));
    // The user part is only what comes before the FIRST colon.
    assert!(!device(Some(&basic("device:pa")), &secret));
    let secret = secrets(&[(INGEST_PASSWORD, "word")]);
    assert!(!device(Some(&basic("device:pa:ss:word")), &secret));
}

#[test]
fn device_scheme_is_case_insensitive() {
    let encoded = b64(format!("device:{DEVICE_PW}").as_bytes());
    for scheme in ["Basic", "basic", "BASIC", "bAsIc"] {
        let header = format!("{scheme} {encoded}");
        assert!(device(Some(&header), full()), "scheme {scheme}");
    }
}

#[test]
fn device_surrounding_whitespace_is_tolerated() {
    let encoded = b64(format!("device:{DEVICE_PW}").as_bytes());
    for header in [
        format!(" Basic {encoded}"),
        format!("Basic {encoded} "),
        format!("  Basic    {encoded}   "),
        format!("Basic\t{encoded}"),
        format!("\tBasic\t{encoded}\t"),
        format!("Basic \t {encoded} \t"),
    ] {
        assert!(device(Some(&header), full()), "{header:?}");
    }
}

#[test]
fn device_rejects_a_bearer_header() {
    assert!(!device(Some(&bearer(DEVICE_PW)), full()));
    assert!(!device(
        Some(&bearer(&b64(format!("device:{DEVICE_PW}").as_bytes()))),
        full()
    ));
    assert!(!device(Some(&bearer(READ)), full()));
    assert!(!device(Some(&bearer(ADMIN)), full()));
}

#[test]
fn device_rejects_a_missing_or_blank_header() {
    assert!(!device(None, full()));
    assert!(!device(Some(""), full()));
    assert!(!device(Some("Basic"), full()));
    assert!(!device(Some("Basic "), full()));
}

#[test]
fn device_with_ingest_password_missing_rejects_everything() {
    let missing = secrets(&[(READ_TOKEN, READ), (ADMIN_TOKEN, ADMIN)]);
    let empty = secrets(&[
        (INGEST_PASSWORD, ""),
        (READ_TOKEN, READ),
        (ADMIN_TOKEN, ADMIN),
    ]);
    let headers = [
        None,
        Some(String::new()),
        Some(basic("device:dev-pass")),
        Some(basic("device:")), // the empty password must not match the empty secret
        Some(basic(":")),
        Some(basic("device")),
        Some("Basic Og==".to_string()),
        Some(bearer(DEVICE_PW)),
        Some(bearer(READ)),
        Some(bearer(ADMIN)),
    ];
    for header in &headers {
        assert!(!device(header.as_deref(), &missing), "missing: {header:?}");
        assert!(!device(header.as_deref(), &empty), "empty: {header:?}");
    }
}

#[test]
fn device_with_no_secrets_at_all_rejects_everything() {
    let none = secrets(&[]);
    assert!(!device(Some(&basic("device:dev-pass")), &none));
    assert!(!device(Some(&basic("device:")), &none));
    assert!(!device(None, &none));
}

#[test]
fn device_password_may_be_non_utf8() {
    // The decoded password is not valid UTF-8; the check must not panic and must not match.
    let header = format!("Basic {}", b64(b"device:\xff\xfe\x00"));
    assert!(!device(Some(&header), full()));
}

// ---------------------------------------------------------------------------
// Read (Bearer READ_TOKEN or ADMIN_TOKEN)
// ---------------------------------------------------------------------------

#[test]
fn read_accepts_read_token() {
    assert!(read(Some(&bearer(READ)), full()));
}

#[test]
fn read_accepts_admin_token() {
    assert!(read(Some(&bearer(ADMIN)), full()));
}

#[test]
fn read_rejects_anything_else() {
    for token in [
        "wrong",
        "read-toke",
        "read-token2",
        "Read-Token",
        DEVICE_PW,
        "admin-toke",
    ] {
        assert!(!read(Some(&bearer(token)), full()), "token {token:?}");
    }
}

#[test]
fn read_scheme_is_case_insensitive() {
    for scheme in ["Bearer", "bearer", "BEARER"] {
        let header = format!("{scheme} {READ}");
        assert!(read(Some(&header), full()), "scheme {scheme}");
    }
    assert!(read(Some(&format!("Bearer\t{READ}\t")), full()));
    assert!(read(Some(&format!("  Bearer   {READ}  ")), full()));
}

#[test]
fn read_with_read_token_missing_keeps_the_admin_token_working() {
    let missing = secrets(&[(ADMIN_TOKEN, ADMIN)]);
    let empty = secrets(&[(READ_TOKEN, ""), (ADMIN_TOKEN, ADMIN)]);
    for secret in [&missing, &empty] {
        assert!(read(Some(&bearer(ADMIN)), secret));
        assert!(!read(Some(&bearer(READ)), secret));
        assert!(!read(Some(&bearer("wrong")), secret));
        assert!(!read(Some("Bearer"), secret));
        assert!(!read(Some("Bearer    "), secret));
        assert!(!read(None, secret));
    }
}

#[test]
fn read_with_both_secrets_missing_rejects_everything() {
    let none = secrets(&[]);
    let blank = secrets(&[(READ_TOKEN, ""), (ADMIN_TOKEN, "")]);
    for secret in [&none, &blank] {
        for header in [
            bearer(READ),
            bearer(ADMIN),
            bearer("x"),
            "Bearer".to_string(),
            "Bearer ".to_string(),
        ] {
            assert!(!read(Some(&header), secret), "{header:?}");
        }
        assert!(!read(None, secret));
    }
}

#[test]
fn read_rejects_an_empty_token_and_a_basic_header() {
    assert!(!read(Some("Bearer"), full()));
    assert!(!read(Some("Bearer    "), full()));
    assert!(!read(Some("Bearer \t "), full()));
    assert!(!read(Some(""), full()));
    assert!(!read(None, full()));
    assert!(!read(Some(&basic(&format!("user:{READ}"))), full()));
    assert!(!read(Some(&basic(&format!("user:{ADMIN}"))), full()));
    assert!(!read(Some(&format!("Basic {READ}")), full()));
}

// ---------------------------------------------------------------------------
// Admin (Bearer ADMIN_TOKEN only)
// ---------------------------------------------------------------------------

#[test]
fn admin_accepts_only_the_admin_token() {
    assert!(admin(Some(&bearer(ADMIN)), full()));
    assert!(!admin(Some(&bearer(READ)), full()));
    assert!(!admin(Some(&bearer("wrong")), full()));
    assert!(!admin(Some(&bearer(DEVICE_PW)), full()));
    assert!(!admin(Some("Bearer"), full()));
    assert!(!admin(Some("Bearer    "), full()));
    assert!(!admin(Some(&basic(&format!("user:{ADMIN}"))), full()));
    assert!(!admin(None, full()));
}

#[test]
fn admin_with_admin_token_missing_rejects_everything() {
    let missing = secrets(&[(INGEST_PASSWORD, DEVICE_PW), (READ_TOKEN, READ)]);
    let empty = secrets(&[
        (INGEST_PASSWORD, DEVICE_PW),
        (READ_TOKEN, READ),
        (ADMIN_TOKEN, ""),
    ]);
    let headers = [
        None,
        Some(String::new()),
        Some(bearer(ADMIN)),
        Some(bearer(READ)),
        Some(bearer("x")),
        Some("Bearer".to_string()),
        Some("Bearer    ".to_string()),
        Some(basic("device:dev-pass")),
        Some(basic("admin:")),
    ];
    for header in &headers {
        assert!(!admin(header.as_deref(), &missing), "missing: {header:?}");
        assert!(!admin(header.as_deref(), &empty), "empty: {header:?}");
    }
}

// ---------------------------------------------------------------------------
// Public
// ---------------------------------------------------------------------------

#[test]
fn public_needs_no_header() {
    assert!(allows(Access::Public, None, full()));
    assert!(allows(Access::Public, None, secrets(&[])));
    // Whatever header is sent, a public route stays open.
    assert!(allows(Access::Public, Some("garbage"), full()));
    assert!(allows(Access::Public, Some(&bearer("wrong")), full()));
}

// ---------------------------------------------------------------------------
// secret_matches
// ---------------------------------------------------------------------------

#[test]
fn secret_matches_equal() {
    assert!(secret_matches(b"hunter2", Some("hunter2")));
    assert!(secret_matches("пароль".as_bytes(), Some("пароль")));
    assert!(secret_matches(b" padded ", Some(" padded ")));
}

#[test]
fn secret_matches_rejects_prefix_suffix_longer_shorter() {
    let expected = Some("hunter2");
    assert!(!secret_matches(b"hunter", expected)); // prefix
    assert!(!secret_matches(b"unter2", expected)); // suffix
    assert!(!secret_matches(b"hunter22", expected)); // longer
    assert!(!secret_matches(b"hunter2 ", expected)); // longer by a space
    assert!(!secret_matches(b"h", expected)); // shorter
    assert!(!secret_matches(b"HUNTER2", expected)); // other case
    assert!(!secret_matches(b"hunter3", expected)); // same length
}

#[test]
fn secret_matches_allows_non_utf8_bytes() {
    // Not valid UTF-8: no panic, no match with any text secret.
    assert!(!secret_matches(&[0xff, 0xfe, 0xfd], Some("hunter2")));
    assert!(!secret_matches(b"hunter2\xff", Some("hunter2")));
    assert!(!secret_matches(&[0x00], Some("hunter2")));
    // Bytes of valid UTF-8 given as raw bytes still match.
    assert!(secret_matches(&[0xd0, 0xb6], Some("ж")));
    assert!(!secret_matches(&[0xb6, 0xd0], Some("ж")));
}

#[test]
fn secret_matches_rejects_a_missing_or_empty_expected_secret() {
    assert!(!secret_matches(b"hunter2", None));
    assert!(!secret_matches(b"hunter2", Some("")));
    // An empty credential must not match an empty or missing secret.
    assert!(!secret_matches(b"", None));
    assert!(!secret_matches(b"", Some("")));
}

#[test]
fn secret_matches_rejects_an_empty_given() {
    assert!(!secret_matches(b"", Some("hunter2")));
}

// ---------------------------------------------------------------------------
// Header parsers
// ---------------------------------------------------------------------------

#[test]
fn basic_password_returns_what_follows_the_first_colon() {
    assert_eq!(basic_password(&basic("user:pw")), Some(b"pw".to_vec()));
    assert_eq!(basic_password(&basic(":pw")), Some(b"pw".to_vec()));
    assert_eq!(basic_password(&basic("user:a:b")), Some(b"a:b".to_vec()));
    assert_eq!(basic_password(&basic("user:p w")), Some(b"p w".to_vec()));
    let raw = format!("Basic {}", b64(b"user:\xff\xfe"));
    assert_eq!(basic_password(&raw), Some(vec![0xff, 0xfe]));
}

#[test]
fn basic_password_is_none_for_everything_else() {
    assert_eq!(basic_password(&basic("user:")), None);
    assert_eq!(basic_password(&basic("user")), None);
    assert_eq!(basic_password("Basic Og=="), None);
    assert_eq!(basic_password("Basic !!!"), None);
    assert_eq!(basic_password("Basic"), None);
    assert_eq!(basic_password(""), None);
    assert_eq!(basic_password(&bearer("dXNlcjpwdw==")), None);
}

#[test]
fn bearer_token_returns_the_trimmed_token() {
    assert_eq!(bearer_token("Bearer abc"), Some("abc"));
    assert_eq!(bearer_token("bearer abc"), Some("abc"));
    assert_eq!(bearer_token("BEARER abc"), Some("abc"));
    assert_eq!(bearer_token("  Bearer \t abc  "), Some("abc"));
    assert_eq!(bearer_token("Bearer\tabc"), Some("abc"));
}

#[test]
fn bearer_token_is_none_for_everything_else() {
    assert_eq!(bearer_token("Bearer"), None);
    assert_eq!(bearer_token("Bearer "), None);
    assert_eq!(bearer_token("Bearer    "), None);
    assert_eq!(bearer_token(""), None);
    assert_eq!(bearer_token("abc"), None);
    assert_eq!(bearer_token("Basic abc"), None);
    assert_eq!(bearer_token("Bearerabc"), None);
}

// ---------------------------------------------------------------------------
// Access::challenge
// ---------------------------------------------------------------------------

#[test]
fn challenge_per_access_level() {
    assert_eq!(Access::Device.challenge(), "Basic realm=\"aqm\"");
    assert_eq!(Access::Read.challenge(), "Bearer");
    assert_eq!(Access::Admin.challenge(), "Bearer");
}
