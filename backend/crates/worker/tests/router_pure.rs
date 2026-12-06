//! Native tests for the router of `lib.rs`: `resolve`, `parse_rule_id` and
//! `Route::access`.

use aqm_worker::auth::Access;
use aqm_worker::error::ApiError;
use aqm_worker::{parse_rule_id, require_https, resolve, Route};

const METHODS: [&str; 7] = ["GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS"];

fn err(method: &str, path: &str) -> ApiError {
    match resolve(method, path) {
        Ok(route) => panic!("{method} {path:?} resolved to {route:?}"),
        Err(err) => err,
    }
}

fn assert_not_found(method: &str, path: &str) {
    let e = err(method, path);
    assert_eq!(e.status, 404, "{method} {path:?}");
    assert_eq!(e.code, "not_found", "{method} {path:?}");
    assert!(e.headers.is_empty(), "{method} {path:?}: no Allow on a 404");
}

fn assert_method_not_allowed(method: &str, path: &str, allow: &str) {
    let e = err(method, path);
    assert_eq!(e.status, 405, "{method} {path:?}");
    assert_eq!(e.code, "method_not_allowed", "{method} {path:?}");
    assert_eq!(
        e.headers,
        vec![("Allow", allow.to_string())],
        "{method} {path:?}"
    );
}

fn assert_bad_request(raw: &str) {
    let e = parse_rule_id(raw).expect_err(raw);
    assert_eq!(e.status, 400, "{raw:?}");
    assert_eq!(e.code, "bad_request", "{raw:?}");
}

// ---------------------------------------------------------------------------
// resolve: the 8 stage-1 routes
// ---------------------------------------------------------------------------

#[test]
fn resolves_the_eight_routes() {
    assert_eq!(resolve("POST", "/otlp/v1/metrics"), Ok(Route::Ingest));
    assert_eq!(resolve("GET", "/v1/latest"), Ok(Route::Latest));
    assert_eq!(resolve("GET", "/v1/alerts"), Ok(Route::Alerts));
    assert_eq!(resolve("GET", "/v1/alerts/rules"), Ok(Route::RulesList));
    assert_eq!(
        resolve("PUT", "/v1/alerts/rules/7"),
        Ok(Route::RulePut("7"))
    );
    assert_eq!(
        resolve("DELETE", "/v1/alerts/rules/7"),
        Ok(Route::RuleDelete("7"))
    );
    assert_eq!(resolve("POST", "/v1/alerts/test"), Ok(Route::AlertTest));
    assert_eq!(resolve("GET", "/healthz"), Ok(Route::Health));
}

#[test]
fn rule_id_is_returned_raw_and_parsed_later() {
    // The id is parsed after the credentials are checked, so resolve keeps the text.
    assert_eq!(
        resolve("PUT", "/v1/alerts/rules/abc"),
        Ok(Route::RulePut("abc"))
    );
    assert_eq!(
        resolve("DELETE", "/v1/alerts/rules/0"),
        Ok(Route::RuleDelete("0"))
    );
    assert_eq!(
        resolve("PUT", "/v1/alerts/rules/-1"),
        Ok(Route::RulePut("-1"))
    );
    assert_eq!(
        resolve("PUT", "/v1/alerts/rules/9223372036854775807"),
        Ok(Route::RulePut("9223372036854775807"))
    );
}

#[test]
fn rules_path_and_rule_id_path_are_different_routes() {
    assert_eq!(resolve("GET", "/v1/alerts/rules"), Ok(Route::RulesList));
    // `/rules/{id}` has no GET, and `/rules` has no PUT/DELETE.
    assert_method_not_allowed("GET", "/v1/alerts/rules/7", "PUT, DELETE");
    assert_method_not_allowed("PUT", "/v1/alerts/rules", "GET");
    assert_method_not_allowed("DELETE", "/v1/alerts/rules", "GET");
}

// ---------------------------------------------------------------------------
// resolve: 405 with Allow
// ---------------------------------------------------------------------------

#[test]
fn known_path_with_another_method_is_405_with_allow() {
    let table: [(&str, &[&str], &str); 8] = [
        ("/otlp/v1/metrics", &["POST"], "POST"),
        ("/v1/latest", &["GET"], "GET"),
        ("/v1/alerts", &["GET"], "GET"),
        ("/v1/alerts/rules", &["GET"], "GET"),
        ("/v1/alerts/rules/5", &["PUT", "DELETE"], "PUT, DELETE"),
        ("/v1/alerts/test", &["POST"], "POST"),
        ("/healthz", &["GET"], "GET"),
        ("/v1/alerts/rules/abc", &["PUT", "DELETE"], "PUT, DELETE"),
    ];
    for (path, allowed, allow) in table {
        for method in METHODS {
            if allowed.contains(&method) {
                assert!(
                    resolve(method, path).is_ok(),
                    "{method} {path} must resolve"
                );
            } else {
                assert_method_not_allowed(method, path, allow);
            }
        }
    }
}

#[test]
fn method_not_allowed_names_the_allowed_methods() {
    assert_method_not_allowed("GET", "/otlp/v1/metrics", "POST");
    assert_method_not_allowed("POST", "/v1/latest", "GET");
    assert_method_not_allowed("POST", "/v1/alerts", "GET");
    assert_method_not_allowed("GET", "/v1/alerts/test", "POST");
    assert_method_not_allowed("POST", "/healthz", "GET");
    assert_method_not_allowed("PATCH", "/v1/alerts/rules/1", "PUT, DELETE");
}

// ---------------------------------------------------------------------------
// resolve: 404
// ---------------------------------------------------------------------------

#[test]
fn unknown_paths_are_404() {
    for path in [
        "",
        "/",
        "/v1",
        "/v1/latest/",
        "/healthz/",
        "/V1/latest",
        "/v1/alerts/rules/",
        "/v1/alerts/rules/1/x",
    ] {
        assert_not_found("GET", path);
    }
}

#[test]
fn unknown_paths_are_404_for_every_method() {
    for path in [
        "",
        "/",
        "/v1",
        "/v1/latest/",
        "/healthz/",
        "/V1/latest",
        "/v1/alerts/rules/",
        "/v1/alerts/rules/1/x",
        "/nope",
        "/v1/alerts/test/1",
        "/otlp/v1/metrics/",
        "/otlp",
        "/otlp/v1",
        "//v1/latest",
        "/v1//latest",
        "v1/latest",
        "healthz",
    ] {
        for method in METHODS {
            assert_not_found(method, path);
        }
    }
}

#[test]
fn empty_rule_id_is_not_found_even_with_put_and_delete() {
    assert_not_found("PUT", "/v1/alerts/rules/");
    assert_not_found("DELETE", "/v1/alerts/rules/");
    assert_not_found("PUT", "/v1/alerts/rules/1/x");
    assert_not_found("DELETE", "/v1/alerts/rules/1/x");
}

#[test]
fn path_is_case_sensitive() {
    assert_not_found("GET", "/Healthz");
    assert_not_found("GET", "/v1/Latest");
    assert_not_found("POST", "/OTLP/v1/metrics");
}

// ---------------------------------------------------------------------------
// parse_rule_id
// ---------------------------------------------------------------------------

#[test]
fn parse_rule_id_accepts_positive_integers() {
    assert_eq!(parse_rule_id("1").unwrap(), 1);
    assert_eq!(parse_rule_id("42").unwrap(), 42);
    assert_eq!(parse_rule_id("9223372036854775807").unwrap(), i64::MAX);
}

#[test]
fn parse_rule_id_rejects_everything_else_with_400() {
    for raw in [
        "0",
        "-1",
        "+1",
        "1.0",
        "abc",
        "",
        " 1",
        "99999999999999999999",
        // extra shapes
        "1 ",
        "1e3",
        "0x10",
        "-0",
        "1_000",
        "9223372036854775808",
        "\u{0661}", // Arabic-Indic digit one
        "１",       // full-width digit one
    ] {
        assert_bad_request(raw);
    }
}

// ---------------------------------------------------------------------------
// Route::access
// ---------------------------------------------------------------------------

#[test]
fn route_access_levels() {
    assert_eq!(Route::Ingest.access(), Access::Device);
    assert_eq!(Route::Latest.access(), Access::Read);
    assert_eq!(Route::Alerts.access(), Access::Read);
    assert_eq!(Route::RulesList.access(), Access::Admin);
    assert_eq!(Route::RulePut("1").access(), Access::Admin);
    assert_eq!(Route::RuleDelete("1").access(), Access::Admin);
    assert_eq!(Route::AlertTest.access(), Access::Admin);
    assert_eq!(Route::Health.access(), Access::Public);
}

#[test]
fn resolved_routes_carry_their_access_level() {
    let cases = [
        ("POST", "/otlp/v1/metrics", Access::Device),
        ("GET", "/v1/latest", Access::Read),
        ("GET", "/v1/alerts", Access::Read),
        ("GET", "/v1/alerts/rules", Access::Admin),
        ("PUT", "/v1/alerts/rules/3", Access::Admin),
        ("DELETE", "/v1/alerts/rules/3", Access::Admin),
        ("POST", "/v1/alerts/test", Access::Admin),
        ("GET", "/healthz", Access::Public),
    ];
    for (method, path, access) in cases {
        assert_eq!(
            resolve(method, path).unwrap().access(),
            access,
            "{method} {path}"
        );
    }
}

// ---------------------------------------------------------------------------
// require_https
// ---------------------------------------------------------------------------

#[test]
fn require_https_allows_https_and_local_loopback_only() {
    for ok_url in [
        "https://aqm-worker.example.workers.dev/healthz",
        "HTTPS://aqm-worker.example.workers.dev/v1/latest?device=s1",
        "http://localhost:8787/v1/latest",
        "http://LOCALHOST/healthz",
        "http://127.0.0.1/healthz",
        "http://127.0.0.1:8850/otlp/v1/metrics",
        "http://[::1]/healthz",
        "http://[::1]:8787/healthz",
    ] {
        assert_eq!(require_https(ok_url), Ok(()), "{ok_url}");
    }

    for bad_url in [
        "http://aqm-worker.example.workers.dev/healthz",
        "http://aqm-worker.example.workers.dev:8080/v1/latest",
        "http://192.168.1.10:8787/healthz",
        "http://localhost.evil.example/healthz",
        "http://localhost./healthz",
        "http://evil.com@localhost/healthz",
        "http://localhost@evil.com/healthz",
        "https://user:pass@example.com/healthz",
        "http://[::1]evil.com/healthz",
        "http://[::1/healthz",
        "http://[::1]:abc/healthz",
        "http://localhost:abc/healthz",
        "http:///healthz",
        "https:///healthz",
        "ws://localhost:8787/healthz",
        "/healthz",
    ] {
        let err = require_https(bad_url).expect_err(bad_url);
        assert_eq!(err.status, 400, "{bad_url}");
        assert_eq!(err.code, "bad_request", "{bad_url}");
    }
}
