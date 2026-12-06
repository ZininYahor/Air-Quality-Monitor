//! The single error format of the API, `{"error": {"code": "...", "message": "..."}}`
//! ([`aqm_model::ErrorBody`]), and the JSON answer helper shared by all handlers.
//!
//! Handlers return [`ApiResult`]; the router turns an [`ApiError`] into a response,
//! so no handler builds an error body by hand and the fetch entry never fails.

use std::fmt::Display;

use aqm_model::{ErrorBody, ErrorDetail};
use serde::Serialize;
use worker::{console_error, Response};

/// What every route handler returns.
pub type ApiResult = std::result::Result<Response, ApiError>;

/// An error answer: HTTP status, stable code, text for the client, and an
/// internal detail that is logged for server faults but never sent.
#[derive(Clone, Debug, PartialEq)]
pub struct ApiError {
    pub status: u16,
    /// Stable snake_case code, e.g. `unauthorized`.
    pub code: &'static str,
    /// Safe to show to the client.
    pub message: String,
    /// Logged for server faults (5xx except 501), never sent: database errors, Rust errors.
    pub detail: Option<String>,
    /// Extra response headers, e.g. `WWW-Authenticate` or `Allow`.
    pub headers: Vec<(&'static str, String)>,
}

impl ApiError {
    pub fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        ApiError {
            status,
            code,
            message: message.into(),
            detail: None,
            headers: Vec::new(),
        }
    }

    /// 401. `challenge` goes into `WWW-Authenticate`, e.g. `Bearer`.
    pub fn unauthorized(challenge: &str) -> Self {
        Self::new(401, "unauthorized", "missing or wrong credentials")
            .with_header("WWW-Authenticate", challenge)
    }

    /// 400: the request cannot be understood.
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(400, "bad_request", message)
    }

    /// 413: body larger than [`aqm_model::MAX_BODY_BYTES`].
    pub fn payload_too_large() -> Self {
        Self::new(
            413,
            "payload_too_large",
            format!(
                "request body is larger than {} bytes",
                aqm_model::MAX_BODY_BYTES
            ),
        )
    }

    /// 404: no such route, or no such object.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(404, "not_found", message)
    }

    /// 405: the path exists but not with this method. `allow` lists the methods.
    pub fn method_not_allowed(allow: &str) -> Self {
        Self::new(405, "method_not_allowed", format!("use {allow}")).with_header("Allow", allow)
    }

    /// 400 for a rule body that parses but breaks the rule constraints.
    pub fn invalid_rule(message: impl Into<String>) -> Self {
        Self::new(400, "invalid_rule", message)
    }

    /// 503: D1 is unreachable or its daily limit is used up. `detail` is logged.
    pub fn database_unavailable(detail: impl Display) -> Self {
        Self::new(
            503,
            "database_unavailable",
            "database is unavailable, try again later",
        )
        .with_detail(detail)
    }

    /// 501: the route exists but has no implementation yet.
    pub fn not_implemented(what: &str) -> Self {
        Self::new(
            501,
            "not_implemented",
            format!("{what} is not implemented yet"),
        )
    }

    /// 500 for anything unexpected. `detail` is logged, the client sees a fixed text.
    pub fn internal(detail: impl Display) -> Self {
        Self::new(500, "internal", "internal error").with_detail(detail)
    }

    pub fn with_detail(mut self, detail: impl Display) -> Self {
        self.detail = Some(detail.to_string());
        self
    }

    pub fn with_header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }

    /// The JSON body sent to the client.
    pub fn body(&self) -> ErrorBody {
        ErrorBody {
            error: ErrorDetail {
                code: self.code.to_string(),
                message: self.message.clone(),
            },
        }
    }

    /// The line written to the Worker log for a server fault (5xx except 501);
    /// `None` for anything else.
    pub fn log_line(&self) -> Option<String> {
        (self.status >= 500 && self.status != 501).then(|| match &self.detail {
            Some(detail) => format!("{} {}: {}", self.status, self.code, detail),
            None => format!("{} {}", self.status, self.code),
        })
    }

    /// Builds the response; logs server faults first (see [`ApiError::log_line`]).
    pub fn into_response(self) -> worker::Result<Response> {
        if let Some(line) = self.log_line() {
            console_error!("{line}");
        }
        let mut response = Response::from_json(&self.body())?.with_status(self.status);
        let headers = response.headers_mut();
        for (name, value) in &self.headers {
            headers.set(name, value)?;
        }
        Ok(response)
    }
}

impl Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}: {}", self.status, self.code, self.message)
    }
}

/// Any `worker::Error` that reaches the router unhandled is a 500. Map database
/// errors to [`ApiError::database_unavailable`] explicitly where 503 is wanted.
impl From<worker::Error> for ApiError {
    fn from(err: worker::Error) -> Self {
        ApiError::internal(err)
    }
}

/// A JSON answer with the given status.
pub fn json<T: Serialize>(status: u16, body: &T) -> ApiResult {
    let mut response = Response::from_json(body)?.with_status(status);
    response.headers_mut().set("cache-control", "no-store")?;
    Ok(response)
}

/// A pre-encoded JSON answer with the given status (avoids `serde_json` on
/// constant bodies like `"{}"` and `{"status":"ok"}`).
pub fn static_json(status: u16, body: &str) -> ApiResult {
    let mut response = Response::ok(body)?.with_status(status);
    let headers = response.headers_mut();
    headers.set("content-type", "application/json")?;
    headers.set("content-length", &body.len().to_string())?;
    headers.set("cache-control", "no-store")?;
    Ok(response)
}

/// Turns a handler result into the response sent to the client. Never fails:
/// if even the error body cannot be built, a plain-text 500 goes out.
pub fn respond(result: ApiResult) -> Response {
    let built = match result {
        Ok(response) => Ok(response),
        Err(err) => err.into_response(),
    };
    built.unwrap_or_else(|err| {
        console_error!("failed to build a response: {err}");
        Response::error("internal error", 500).unwrap_or_else(|_| Response::empty().unwrap())
    })
}
