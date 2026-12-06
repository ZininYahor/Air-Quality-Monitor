//! Native tests for the pure part of `error`: the constructors, `body`,
//! `log_line` and the `status`, `code` and `headers` fields.

use aqm_model::{ErrorBody, MAX_BODY_BYTES};
use aqm_worker::error::ApiError;

fn json(err: &ApiError) -> String {
    serde_json::to_string(&err.body()).unwrap()
}

// ---------------------------------------------------------------------------
// Constructors: status, code, headers
// ---------------------------------------------------------------------------

#[test]
fn unauthorized_is_401_with_www_authenticate() {
    let e = ApiError::unauthorized("Bearer");
    assert_eq!(e.status, 401);
    assert_eq!(e.code, "unauthorized");
    assert_eq!(e.headers, vec![("WWW-Authenticate", "Bearer".to_string())]);
    assert_eq!(e.detail, None);

    let e = ApiError::unauthorized("Basic realm=\"aqm\"");
    assert_eq!(
        e.headers,
        vec![("WWW-Authenticate", "Basic realm=\"aqm\"".to_string())]
    );
}

#[test]
fn bad_request_is_400() {
    let e = ApiError::bad_request("rule id must be a positive integer");
    assert_eq!(e.status, 400);
    assert_eq!(e.code, "bad_request");
    assert_eq!(e.message, "rule id must be a positive integer");
    assert!(e.headers.is_empty());
    assert_eq!(e.detail, None);
}

#[test]
fn payload_too_large_is_413_and_names_the_limit() {
    let e = ApiError::payload_too_large();
    assert_eq!(e.status, 413);
    assert_eq!(e.code, "payload_too_large");
    assert_eq!(MAX_BODY_BYTES, 65536);
    assert!(e.message.contains("65536"), "{}", e.message);
    assert!(e.headers.is_empty());
}

#[test]
fn not_found_is_404() {
    let e = ApiError::not_found("no such rule");
    assert_eq!(e.status, 404);
    assert_eq!(e.code, "not_found");
    assert_eq!(e.message, "no such rule");
    assert!(e.headers.is_empty());
}

#[test]
fn method_not_allowed_is_405_with_allow() {
    let e = ApiError::method_not_allowed("POST");
    assert_eq!(e.status, 405);
    assert_eq!(e.code, "method_not_allowed");
    assert_eq!(e.headers, vec![("Allow", "POST".to_string())]);

    let e = ApiError::method_not_allowed("PUT, DELETE");
    assert_eq!(e.headers, vec![("Allow", "PUT, DELETE".to_string())]);
}

#[test]
fn invalid_rule_is_400_with_its_own_code() {
    let e = ApiError::invalid_rule("fire_at must be a number");
    assert_eq!(e.status, 400);
    assert_eq!(e.code, "invalid_rule");
    assert_eq!(e.message, "fire_at must be a number");
    assert!(e.headers.is_empty());
}

#[test]
fn database_unavailable_is_503() {
    let e = ApiError::database_unavailable("D1_ERROR: daily limit");
    assert_eq!(e.status, 503);
    assert_eq!(e.code, "database_unavailable");
    assert_eq!(e.detail.as_deref(), Some("D1_ERROR: daily limit"));
    assert!(e.headers.is_empty());
}

#[test]
fn not_implemented_is_501() {
    let e = ApiError::not_implemented("alert test");
    assert_eq!(e.status, 501);
    assert_eq!(e.code, "not_implemented");
    assert!(e.message.contains("alert test"), "{}", e.message);
    assert_eq!(e.detail, None);
    assert!(e.headers.is_empty());
}

#[test]
fn internal_is_500() {
    let e = ApiError::internal("index out of bounds");
    assert_eq!(e.status, 500);
    assert_eq!(e.code, "internal");
    assert_eq!(e.detail.as_deref(), Some("index out of bounds"));
    assert!(e.headers.is_empty());
}

#[test]
fn detail_accepts_any_display_value() {
    assert_eq!(ApiError::internal(42).detail.as_deref(), Some("42"));
    assert_eq!(
        ApiError::database_unavailable(format_args!("x{}", 1))
            .detail
            .as_deref(),
        Some("x1")
    );
}

#[test]
fn with_header_appends_in_order() {
    let e = ApiError::unauthorized("Bearer").with_header("X-Test", "1");
    assert_eq!(
        e.headers,
        vec![
            ("WWW-Authenticate", "Bearer".to_string()),
            ("X-Test", "1".to_string())
        ]
    );
}

// ---------------------------------------------------------------------------
// body()
// ---------------------------------------------------------------------------

#[test]
fn body_is_exactly_the_error_envelope() {
    let e = ApiError::bad_request("nope");
    assert_eq!(
        json(&e),
        r#"{"error":{"code":"bad_request","message":"nope"}}"#
    );
    let e = ApiError::unauthorized("Bearer");
    assert_eq!(
        json(&e),
        r#"{"error":{"code":"unauthorized","message":"missing or wrong credentials"}}"#
    );
    let e = ApiError::internal("secret detail");
    assert_eq!(
        json(&e),
        r#"{"error":{"code":"internal","message":"internal error"}}"#
    );
}

#[test]
fn body_round_trips_through_error_body() {
    let errors = [
        ApiError::unauthorized("Bearer"),
        ApiError::bad_request("quote \" and \\ and \n newline and ж"),
        ApiError::payload_too_large(),
        ApiError::not_found("no such route"),
        ApiError::method_not_allowed("PUT, DELETE"),
        ApiError::invalid_rule("bad"),
        ApiError::database_unavailable("down"),
        ApiError::not_implemented("x"),
        ApiError::internal("boom"),
    ];
    for e in &errors {
        let text = json(e);
        let parsed: ErrorBody = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed, e.body(), "{text}");
        assert_eq!(parsed.error.code, e.code);
        assert_eq!(parsed.error.message, e.message);
    }
}

#[test]
fn body_has_only_code_and_message() {
    for e in [
        ApiError::internal("secret detail"),
        ApiError::database_unavailable("secret detail"),
        ApiError::bad_request("x").with_detail("secret detail"),
    ] {
        let value: serde_json::Value = serde_json::from_str(&json(&e)).unwrap();
        let object = value.as_object().unwrap();
        assert_eq!(object.len(), 1, "{value}");
        let inner = object["error"].as_object().unwrap();
        let mut keys: Vec<&str> = inner.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["code", "message"]);
    }
}

#[test]
fn detail_never_appears_in_the_body() {
    for e in [
        ApiError::internal("secret detail"),
        ApiError::database_unavailable("secret detail"),
        ApiError::bad_request("x").with_detail("secret detail"),
    ] {
        let text = json(&e);
        assert!(!text.contains("secret detail"), "{text}");
        assert!(!text.contains("detail"), "{text}");
        assert!(!e.body().error.message.contains("secret"));
    }
}

// ---------------------------------------------------------------------------
// log_line()
// ---------------------------------------------------------------------------

#[test]
fn log_line_is_none_for_4xx_and_501() {
    let errors = [
        ApiError::unauthorized("Bearer"),
        ApiError::bad_request("x"),
        ApiError::payload_too_large(),
        ApiError::not_found("x"),
        ApiError::method_not_allowed("GET"),
        ApiError::invalid_rule("x"),
        ApiError::not_implemented("x"),
        // Even with a detail, a client error is not logged.
        ApiError::bad_request("x").with_detail("d"),
        ApiError::not_implemented("x").with_detail("d"),
    ];
    for e in &errors {
        assert_eq!(e.log_line(), None, "{} {}", e.status, e.code);
    }
}

#[test]
fn log_line_for_500_and_503() {
    assert_eq!(
        ApiError::internal("index out of bounds")
            .log_line()
            .as_deref(),
        Some("500 internal: index out of bounds")
    );
    assert_eq!(
        ApiError::database_unavailable("D1_ERROR: daily limit")
            .log_line()
            .as_deref(),
        Some("503 database_unavailable: D1_ERROR: daily limit")
    );
}

#[test]
fn log_line_for_a_server_fault_without_detail_has_no_colon() {
    let e = ApiError::new(502, "bad_gateway", "upstream");
    assert_eq!(e.log_line().as_deref(), Some("502 bad_gateway"));
}
