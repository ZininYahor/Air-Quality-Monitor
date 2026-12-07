//! Request routing, rule-id parsing and HTTPS enforcement.

use super::auth::Access;
use super::error::ApiError;

/// Stage-1 routes (design: "Адреса"). `{id}` is still raw text here; it is
/// parsed after the credentials are checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route<'a> {
    Ingest,
    Latest,
    Alerts,
    RulesList,
    RulePut(&'a str),
    RuleDelete(&'a str),
    AlertTest,
    Health,
}

impl Route<'_> {
    pub fn access(self) -> Access {
        match self {
            Route::Ingest => Access::Device,
            Route::Latest | Route::Alerts => Access::Read,
            Route::RulesList | Route::RulePut(_) | Route::RuleDelete(_) | Route::AlertTest => {
                Access::Admin
            }
            Route::Health => Access::Public,
        }
    }
}

/// Finds the route for a method and path. Unknown path: 404; known path with
/// another method: 405 with `Allow`. Zero heap allocations.
pub fn resolve<'a>(method: &str, path: &'a str) -> Result<Route<'a>, ApiError> {
    let (route, allow) = match (method, path) {
        ("POST", "/otlp/v1/metrics") => (Some(Route::Ingest), "POST"),
        (_, "/otlp/v1/metrics") => (None, "POST"),
        ("GET", "/v1/latest") => (Some(Route::Latest), "GET"),
        (_, "/v1/latest") => (None, "GET"),
        ("GET", "/v1/alerts") => (Some(Route::Alerts), "GET"),
        (_, "/v1/alerts") => (None, "GET"),
        ("GET", "/v1/alerts/rules") => (Some(Route::RulesList), "GET"),
        (_, "/v1/alerts/rules") => (None, "GET"),
        ("POST", "/v1/alerts/test") => (Some(Route::AlertTest), "POST"),
        (_, "/v1/alerts/test") => (None, "POST"),
        ("GET", "/healthz") => (Some(Route::Health), "GET"),
        (_, "/healthz") => (None, "GET"),
        _ => match path.strip_prefix("/v1/alerts/rules/") {
            Some(id) if !id.is_empty() && !id.contains('/') => match method {
                "PUT" => (Some(Route::RulePut(id)), ""),
                "DELETE" => (Some(Route::RuleDelete(id)), ""),
                _ => (None, "PUT, DELETE"),
            },
            _ => return Err(not_found()),
        },
    };
    route.ok_or_else(|| ApiError::method_not_allowed(allow))
}

fn not_found() -> ApiError {
    ApiError::not_found("no such route")
}

/// A rule id from the path: a positive integer written with digits only.
pub fn parse_rule_id(raw: &str) -> Result<i64, ApiError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad_id());
    }
    match raw.parse::<i64>() {
        Ok(id) if id > 0 => Ok(id),
        _ => Err(bad_id()),
    }
}

fn bad_id() -> ApiError {
    ApiError::bad_request("rule id must be a positive integer")
}

/// Extracts the path portion of a full request URL (`https://host/a/b?c=1` →
/// `/a/b`) without allocating or calling back into JS `URL`.
pub fn path_of_url(raw_url: &str) -> &str {
    let after_scheme = raw_url.split_once("://").map_or(raw_url, |(_, rest)| rest);
    let path_and_rest = match after_scheme.find('/') {
        Some(idx) => &after_scheme[idx..],
        None => "/",
    };
    path_and_rest.split(['?', '#']).next().unwrap_or("/")
}

/// Refuses plain `http://` requests except on loopback (`localhost`,
/// `127.0.0.1`, `[::1]`), which `wrangler dev` and the local e2e suite use.
pub fn require_https(raw_url: &str) -> Result<(), ApiError> {
    let Some((scheme, rest)) = raw_url.split_once("://") else {
        return Err(ApiError::bad_request("HTTPS is required"));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(ApiError::bad_request("HTTPS is required"));
    }
    if scheme.eq_ignore_ascii_case("https") {
        return Ok(());
    }
    if scheme.eq_ignore_ascii_case("http") {
        let bare = if let Some(v6) = authority.strip_prefix('[') {
            let Some((addr, after)) = v6.split_once(']') else {
                return Err(ApiError::bad_request("HTTPS is required"));
            };
            if !valid_optional_port(after) {
                return Err(ApiError::bad_request("HTTPS is required"));
            }
            addr
        } else if let Some((name, port)) = authority.split_once(':') {
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return Err(ApiError::bad_request("HTTPS is required"));
            }
            name
        } else {
            authority
        };
        if bare.eq_ignore_ascii_case("localhost") || bare == "127.0.0.1" || bare == "::1" {
            return Ok(());
        }
    }
    Err(ApiError::bad_request("HTTPS is required"))
}

fn valid_optional_port(after_host: &str) -> bool {
    if after_host.is_empty() {
        return true;
    }
    match after_host.strip_prefix(':') {
        Some(port) => !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()),
        None => false,
    }
}
