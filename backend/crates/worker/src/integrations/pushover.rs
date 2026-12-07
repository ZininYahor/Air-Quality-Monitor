//! One request to Pushover (design: "Канал: Pushover", "Отправка и повтор").
//!
//! `POST $PUSHOVER_URL` with a JSON body: the [`PushoverMessage`] fields plus
//! `token` (`PUSHOVER_TOKEN`) and `user` (`PUSHOVER_USER`). The answer becomes a
//! [`SendOutcome`]:
//!
//! - HTTP 200: `Accepted`;
//! - any 4xx, 429 included: `Refused` with Pushover's error text (never retry:
//!   Pushover may block the sender's address after repeated 4xx);
//! - 5xx, no answer within [`TIMEOUT_MS`], or a network error: `Failed`;
//! - any other status: `Failed` as well.
//!
//! If a key or the URL is not set, nothing is sent and the outcome is
//! `Refused` with no status.

use std::pin::pin;
use std::time::Duration;

use aqm_model::{PushoverMessage, SendOutcome};
use futures_util::future::{select, Either};
use serde::Serialize;
use wasm_bindgen::JsValue;
use worker::web_sys::{
    Headers as JsHeaders, Request as JsRequest, RequestInit as JsRequestInit, RequestRedirect,
};
use worker::{AbortController, Delay, Env, Fetch, Request};

pub const PUSHOVER_TOKEN: &str = "PUSHOVER_TOKEN";
pub const PUSHOVER_USER: &str = "PUSHOVER_USER";
/// Plain var; .dev.vars points it at tools/pushover-stub.mjs.
pub const PUSHOVER_URL: &str = "PUSHOVER_URL";

/// Wait at most this long for Pushover's answer.
pub const TIMEOUT_MS: u64 = 10_000;

/// Longest reason kept from a response body, in characters.
const MAX_REASON_CHARS: usize = 500;

#[derive(Serialize)]
struct Body<'a> {
    token: &'a str,
    user: &'a str,
    #[serde(flatten)]
    message: &'a PushoverMessage,
}

/// Sends one message. Never fails: every problem is in the outcome.
pub async fn send(env: &Env, message: &PushoverMessage) -> SendOutcome {
    let token = setting(env, PUSHOVER_TOKEN);
    let user = setting(env, PUSHOVER_USER);
    let url = setting(env, PUSHOVER_URL);
    let (Some(token), Some(user), Some(url)) = (token, user, url) else {
        return SendOutcome::Refused {
            status: None,
            reason: format!(
                "not sent: {PUSHOVER_TOKEN}, {PUSHOVER_USER} and {PUSHOVER_URL} must all be set"
            ),
        };
    };

    if crate::http::router::require_https(&url).is_err() {
        return SendOutcome::Refused {
            status: None,
            reason: format!("not sent: {PUSHOVER_URL} must use https"),
        };
    }

    let body = match serde_json::to_string(&Body {
        token: &token,
        user: &user,
        message,
    }) {
        Ok(body) => body,
        Err(err) => return failed(None, format!("cannot encode the request: {err}")),
    };
    let request = match build_request(&url, body) {
        Ok(request) => request,
        // A malformed URL will not heal by retrying.
        Err(err) => {
            return SendOutcome::Refused {
                status: None,
                reason: format!("not sent: bad {PUSHOVER_URL}: {err}"),
            }
        }
    };

    let controller = AbortController::default();
    let signal = controller.signal();
    let fetcher = Fetch::Request(request);
    let result = {
        let work = pin!(async {
            let mut response = fetcher
                .send_with_signal(&signal)
                .await
                .map_err(|err| format!("no answer: {err}"))?;
            let status = response.status_code();
            if status == 200 {
                // Consume the tiny Pushover JSON body so workerd releases the
                // outbound connection slot immediately (6-slot limit per run).
                let _ = response.bytes().await;
                return Ok(SendOutcome::Accepted);
            }
            // The body only matters for the error reason; an unreadable body is not fatal.
            let text = response.text().await.unwrap_or_default();
            Ok(classify(status, &text))
        });
        let timeout = pin!(Delay::from(Duration::from_millis(TIMEOUT_MS)));
        match select(work, timeout).await {
            Either::Left((outcome, _)) => outcome,
            Either::Right(_) => {
                controller.abort();
                Err(format!("no answer within {TIMEOUT_MS} ms"))
            }
        }
    };
    match result {
        Ok(outcome) => outcome,
        Err(reason) => failed(None, reason),
    }
}

fn build_request(url: &str, body: String) -> worker::Result<Request> {
    let headers = JsHeaders::new()?;
    headers.set("Content-Type", "application/json")?;
    let init = JsRequestInit::new();
    init.set_method("POST");
    init.set_redirect(RequestRedirect::Manual);
    init.set_headers(headers.as_ref());
    let js_body = JsValue::from_str(&body);
    init.set_body(&js_body);
    Ok(JsRequest::new_with_str_and_init(url, &init)?.into())
}

/// A secret or var by name; `None` if missing or empty.
fn setting(env: &Env, name: &str) -> Option<String> {
    env.secret(name)
        .ok()
        .map(|value| value.to_string())
        .filter(|value| !value.is_empty())
}

fn failed(status: Option<u16>, reason: String) -> SendOutcome {
    SendOutcome::Failed { status, reason }
}

/// Maps Pushover's status and body to the outcome (no I/O).
pub fn classify(status: u16, body: &str) -> SendOutcome {
    match status {
        200 => SendOutcome::Accepted,
        400..=499 => SendOutcome::Refused {
            status: Some(status),
            reason: reason(body),
        },
        500..=599 => failed(Some(status), reason(body)),
        _ => failed(Some(status), format!("unexpected HTTP status {status}")),
    }
}

/// Pushover's `errors` array joined with "; ", else the start of the body,
/// else a fixed text. The status is not included (it is in the outcome).
pub fn reason(body: &str) -> String {
    if let Some(errors) = pushover_errors(body) {
        return truncate(&errors);
    }
    let body = body.trim();
    if body.is_empty() {
        "empty answer".to_string()
    } else {
        truncate(body)
    }
}

/// The `errors` array of a Pushover answer, e.g.
/// `{"user":"invalid","errors":["user identifier is invalid"],"status":0}`.
pub fn pushover_errors(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(body.as_bytes()).ok()?;
    let errors: Vec<&str> = value
        .get("errors")?
        .as_array()?
        .iter()
        .filter_map(|e| e.as_str())
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .collect();
    (!errors.is_empty()).then(|| errors.join("; "))
}

fn truncate(text: &str) -> String {
    match text.char_indices().nth(MAX_REASON_CHARS) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_string(),
    }
}
