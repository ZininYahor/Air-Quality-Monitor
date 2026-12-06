//! Optional forwarding of stored packets to Grafana Cloud (design: decision 6).
//! It is a switch: it works only when `GRAFANA_ENDPOINT`, `GRAFANA_USERNAME` and
//! `GRAFANA_PASSWORD` are all set in the Worker's secrets. With none of them
//! set nothing happens; with only some of them set a warning is logged and
//! nothing is sent.
//!
//! The ingest path calls [`Target::send`] inside `ctx.wait_until`, so the sensor
//! never waits for Grafana. The body goes out byte for byte as the sensor sent
//! it, with HTTP Basic auth and `Content-Type: application/json`, the way the
//! firmware talked to Grafana directly. A failure is only logged (the HTTP
//! status or the network error, never the body or a credential); there is no
//! retry.

use std::fmt;
use std::pin::pin;
use std::time::Duration;

use base64::Engine as _;
use futures_util::future::{select, Either};
use worker::js_sys::Uint8Array;
use worker::web_sys::{
    Headers as JsHeaders, Request as JsRequest, RequestInit as JsRequestInit, RequestRedirect,
};
use worker::{console_warn, AbortController, Delay, Env, Fetch, Request};

pub const GRAFANA_ENDPOINT: &str = "GRAFANA_ENDPOINT";
pub const GRAFANA_USERNAME: &str = "GRAFANA_USERNAME";
pub const GRAFANA_PASSWORD: &str = "GRAFANA_PASSWORD";

/// Path appended to a bare host in `GRAFANA_ENDPOINT` (the firmware's path).
pub const OTLP_METRICS_PATH: &str = "/otlp/v1/metrics";

/// Wait at most this long for Grafana's answer.
pub const TIMEOUT_MS: u64 = 10_000;

/// Where and how to forward; built from the settings for each packet.
#[derive(Clone, PartialEq, Eq)]
pub struct Target {
    pub url: String,
    /// The whole `Authorization` header value.
    pub authorization: String,
}

impl fmt::Debug for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Target")
            .field("url", &self.url)
            .field("authorization", &"[REDACTED]")
            .finish()
    }
}

impl Target {
    /// The target from the Worker's settings: `None` unless all three are set
    /// and not empty.
    pub fn from_env(env: &Env) -> Option<Target> {
        let endpoint = setting(env, GRAFANA_ENDPOINT);
        let username = setting(env, GRAFANA_USERNAME);
        let password = setting(env, GRAFANA_PASSWORD);
        match (endpoint, username, password) {
            (Some(endpoint), Some(username), Some(password)) => {
                Some(Target::new(&endpoint, &username, &password))
            }
            (None, None, None) => None,
            _ => {
                console_warn!(
                    "grafana forward: off, {GRAFANA_ENDPOINT}, {GRAFANA_USERNAME} and \
                     {GRAFANA_PASSWORD} must all be set"
                );
                None
            }
        }
    }

    pub fn new(endpoint: &str, username: &str, password: &str) -> Target {
        Target {
            url: endpoint_url(endpoint),
            authorization: basic_auth(username, password),
        }
    }

    /// Posts `body` unchanged. Never fails: a problem is logged and dropped.
    pub async fn send(self, body: Vec<u8>) {
        match self.post(&body).await {
            Ok(status) if (200..300).contains(&status) => {}
            Ok(status) => console_warn!("grafana forward: refused with HTTP {status}"),
            Err(reason) => console_warn!("grafana forward: {reason}"),
        }
    }

    /// The HTTP status of Grafana's answer, or why there is none.
    async fn post(&self, body: &[u8]) -> Result<u16, String> {
        if crate::http::router::require_https(&self.url).is_err() {
            return Err(format!("not sent: {GRAFANA_ENDPOINT} must use https"));
        }
        let request = self
            .request(body)
            .map_err(|err| format!("not sent, bad {GRAFANA_ENDPOINT}: {err}"))?;
        let controller = AbortController::default();
        let signal = controller.signal();
        let fetcher = Fetch::Request(request);
        let work = pin!(async {
            let mut response = fetcher
                .send_with_signal(&signal)
                .await
                .map_err(|err| format!("no answer: {err}"))?;
            let status = response.status_code();
            // Consume the response body so workerd releases the outbound
            // connection slot immediately.
            let _ = response.bytes().await;
            Ok(status)
        });
        let timeout = pin!(Delay::from(Duration::from_millis(TIMEOUT_MS)));
        match select(work, timeout).await {
            Either::Left((outcome, _)) => outcome,
            Either::Right(_) => {
                controller.abort();
                Err(format!("no answer within {TIMEOUT_MS} ms"))
            }
        }
    }

    fn request(&self, body: &[u8]) -> worker::Result<Request> {
        let headers = JsHeaders::new()?;
        headers.set("Content-Type", "application/json")?;
        headers.set("Authorization", &self.authorization)?;
        let init = JsRequestInit::new();
        init.set_method("POST");
        init.set_redirect(RequestRedirect::Manual);
        init.set_headers(headers.as_ref());
        let bytes = Uint8Array::from(body);
        init.set_body(bytes.as_ref());
        Ok(JsRequest::new_with_str_and_init(&self.url, &init)?.into())
    }
}

/// `GRAFANA_ENDPOINT` as a URL: a value with an `http://` or `https://` scheme
/// is used as it is; anything else is a bare host (optionally with a port),
/// which becomes `https://<host>/otlp/v1/metrics`.
pub fn endpoint_url(endpoint: &str) -> String {
    let endpoint = endpoint.trim();
    if has_http_scheme(endpoint) {
        endpoint.to_owned()
    } else {
        format!(
            "https://{}{OTLP_METRICS_PATH}",
            endpoint.trim_end_matches('/')
        )
    }
}

fn has_http_scheme(url: &str) -> bool {
    ["http://", "https://"].iter().any(|scheme| {
        url.get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    })
}

/// The `Authorization` header value for HTTP Basic auth.
pub fn basic_auth(username: &str, password: &str) -> String {
    let credentials = format!("{username}:{password}");
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(credentials)
    )
}

/// A secret or var by name; `None` if missing, empty or only spaces.
fn setting(env: &Env, name: &str) -> Option<String> {
    env.secret(name)
        .ok()
        .map(|value| value.to_string())
        .filter(|value| !value.trim().is_empty())
}
