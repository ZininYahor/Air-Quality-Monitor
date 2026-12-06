//! Native tests for the pure helpers of `forward`: `endpoint_url`,
//! `basic_auth` and `OTLP_METRICS_PATH`. Sending (`Target::send`) and reading
//! the settings (`Target::from_env`) need the Workers runtime and are not
//! called here; nothing is sent to Grafana.

use aqm_worker::forward::{basic_auth, endpoint_url, Target, OTLP_METRICS_PATH};
use base64::Engine as _;

// ---------------------------------------------------------------------------
// OTLP_METRICS_PATH
// ---------------------------------------------------------------------------

#[test]
fn metrics_path_is_the_otlp_one() {
    assert_eq!(OTLP_METRICS_PATH, "/otlp/v1/metrics");
}

// ---------------------------------------------------------------------------
// endpoint_url: a full URL is used as given
// ---------------------------------------------------------------------------

#[test]
fn full_https_url_is_used_as_given() {
    for url in [
        "https://otlp-gateway-prod-eu-west-0.grafana.net/otlp/v1/metrics",
        "https://otlp-gateway-prod-eu-west-0.grafana.net/otlp",
        "https://example.com",
        "https://example.com/",
        "https://example.com:4318/v1/metrics?x=1",
    ] {
        assert_eq!(endpoint_url(url), url);
    }
}

#[test]
fn full_http_url_is_used_as_given() {
    for url in [
        "http://localhost:4318/v1/metrics",
        "http://192.168.1.10:4318/otlp/v1/metrics",
        "http://example.com",
        "http://example.com/",
    ] {
        assert_eq!(endpoint_url(url), url);
    }
}

#[test]
fn the_scheme_is_matched_in_any_letter_case_and_kept_as_written() {
    for url in [
        "HTTPS://example.com/otlp/v1/metrics",
        "Https://example.com/otlp/v1/metrics",
        "hTTpS://Example.com/x",
        "HTTP://example.com/otlp/v1/metrics",
        "Http://example.com:8080/x",
        "hTtP://example.com",
    ] {
        assert_eq!(endpoint_url(url), url, "{url}");
    }
}

#[test]
fn a_full_url_is_trimmed() {
    assert_eq!(
        endpoint_url("  https://example.com/otlp/v1/metrics  "),
        "https://example.com/otlp/v1/metrics"
    );
    assert_eq!(
        endpoint_url("\thttp://example.com:4318/v1/metrics\n"),
        "http://example.com:4318/v1/metrics"
    );
    assert_eq!(
        endpoint_url(" HTTPS://Example.com/x "),
        "HTTPS://Example.com/x"
    );
}

// ---------------------------------------------------------------------------
// endpoint_url: a bare host gets the scheme and the path
// ---------------------------------------------------------------------------

#[test]
fn a_bare_host_becomes_an_https_otlp_url() {
    assert_eq!(
        endpoint_url("otlp-gateway-prod-eu-west-0.grafana.net"),
        "https://otlp-gateway-prod-eu-west-0.grafana.net/otlp/v1/metrics"
    );
    assert_eq!(
        endpoint_url("localhost"),
        "https://localhost/otlp/v1/metrics"
    );
    assert_eq!(
        endpoint_url("192.168.1.10"),
        "https://192.168.1.10/otlp/v1/metrics"
    );
}

#[test]
fn a_bare_host_is_trimmed() {
    assert_eq!(
        endpoint_url("  example.com  "),
        "https://example.com/otlp/v1/metrics"
    );
    assert_eq!(
        endpoint_url("\texample.com/\n"),
        "https://example.com/otlp/v1/metrics"
    );
}

#[test]
fn a_trailing_slash_on_a_bare_host_is_removed() {
    assert_eq!(
        endpoint_url("example.com/"),
        "https://example.com/otlp/v1/metrics"
    );
    assert_eq!(
        endpoint_url("  example.com/  "),
        "https://example.com/otlp/v1/metrics"
    );
}

#[test]
fn a_bare_host_keeps_its_port() {
    assert_eq!(
        endpoint_url("example.com:4318"),
        "https://example.com:4318/otlp/v1/metrics"
    );
    assert_eq!(
        endpoint_url("example.com:4318/"),
        "https://example.com:4318/otlp/v1/metrics"
    );
    assert_eq!(
        endpoint_url("localhost:4318"),
        "https://localhost:4318/otlp/v1/metrics"
    );
}

#[test]
fn the_bare_host_result_ends_with_the_path_constant_once() {
    for host in [
        "example.com",
        "example.com/",
        "example.com:4318",
        " example.com ",
    ] {
        let url = endpoint_url(host);
        assert!(url.starts_with("https://"), "{url}");
        assert!(url.ends_with(OTLP_METRICS_PATH), "{url}");
        assert_eq!(url.matches(OTLP_METRICS_PATH).count(), 1, "{url}");
        assert!(!url.contains("//otlp"), "{url}");
    }
}

#[test]
fn text_shorter_than_a_scheme_or_not_ascii_does_not_panic() {
    // Shorter than `http://`, and a cut inside a multi-byte character.
    assert_eq!(endpoint_url("ht"), "https://ht/otlp/v1/metrics");
    // Cut just before a full scheme: only the absence of a panic is checked.
    let _ = endpoint_url("http:");
    let _ = endpoint_url("https:/");
    assert_eq!(
        endpoint_url("пример.рф"),
        "https://пример.рф/otlp/v1/metrics"
    );
    assert_eq!(endpoint_url("µµµµ"), "https://µµµµ/otlp/v1/metrics");
}

#[test]
fn target_new_builds_the_url_and_the_header_from_the_helpers() {
    let target = Target::new(" example.com/ ", "123456", "dummy-grafana-token");
    assert_eq!(target.url, "https://example.com/otlp/v1/metrics");
    assert_eq!(
        target.authorization,
        "Basic MTIzNDU2OmR1bW15LWdyYWZhbmEtdG9rZW4="
    );
    let debug = format!("{target:?}");
    assert!(debug.contains("[REDACTED]"), "{debug}");
    assert!(!debug.contains("MTIzNDU2"), "{debug}");
    assert!(!debug.contains("dummy-grafana-token"), "{debug}");
}

// ---------------------------------------------------------------------------
// basic_auth
// ---------------------------------------------------------------------------

/// The decoded `user:password` of a `Basic <base64>` header value.
fn decoded(header: &str) -> String {
    let encoded = header.strip_prefix("Basic ").expect("`Basic ` prefix");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .expect("valid base64");
    String::from_utf8(bytes).expect("UTF-8")
}

#[test]
fn basic_auth_known_value() {
    assert_eq!(
        basic_auth("123456", "dummy-grafana-token"),
        "Basic MTIzNDU2OmR1bW15LWdyYWZhbmEtdG9rZW4="
    );
}

#[test]
fn basic_auth_keeps_a_colon_in_the_password() {
    // base64 of `user:pa:ss`, computed with the `base64` tool.
    assert_eq!(basic_auth("user", "pa:ss"), "Basic dXNlcjpwYTpzcw==");
    assert_eq!(decoded(&basic_auth("user", "pa:ss")), "user:pa:ss");
    assert_eq!(decoded(&basic_auth("user", ":")), "user::");
}

#[test]
fn basic_auth_keeps_non_ascii_characters_as_utf8() {
    // base64 of the UTF-8 bytes of `user:пароль-µ` and `польз:пароль`.
    assert_eq!(
        basic_auth("user", "пароль-µ"),
        "Basic dXNlcjrQv9Cw0YDQvtC70YwtwrU="
    );
    assert_eq!(
        basic_auth("польз", "пароль"),
        "Basic 0L/QvtC70YzQtzrQv9Cw0YDQvtC70Yw="
    );
    assert_eq!(decoded(&basic_auth("польз", "пароль")), "польз:пароль");
}

#[test]
fn basic_auth_keeps_spaces_and_padding() {
    let header = basic_auth("a", "b");
    assert_eq!(header, "Basic YTpi");
    // Spaces in the credentials are kept, not trimmed.
    assert_eq!(decoded(&basic_auth(" a ", " b ")), " a : b ");
    // `=` padding stays.
    assert_eq!(basic_auth("ab", "c"), "Basic YWI6Yw==");
}
