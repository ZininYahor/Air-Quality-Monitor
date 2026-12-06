//! Cloudflare Worker of the air-quality monitor (design: docs/backend-design.html).
//!
//! The fetch entry resolves the route, checks credentials for the route's
//! access level, then calls the handler. Every error, including an unknown
//! path, goes out in the single error format; the entry never returns `Err`.
//!
//! Module owners: `ingest`, `read`, `rules` and `cron` each belong to one
//! route group; the other modules are shared infrastructure.

use std::future::Future;
use std::pin::Pin;

use worker::{event, Context, Env, Request, Response, ScheduleContext, ScheduledEvent};

pub mod auth;
pub mod cron;
pub mod db;
pub mod error;
pub mod forward;
pub mod ingest;
pub mod notify;
pub mod pushover;
pub mod read;
pub mod rules;

use auth::Access;
use error::{ApiError, ApiResult};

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

#[event(fetch)]
async fn fetch(req: Request, env: Env, ctx: Context) -> worker::Result<Response> {
    Ok(error::respond(dispatch(req, env, &ctx).await))
}

/// A future boxed as a trait object, so that its state machine stays a wasm
/// function of its own instead of being inlined into the caller's. V8
/// compiles wasm lazily, one whole function at its first call: without the
/// boxes all routes were one ~115 KB function that a fresh isolate compiled
/// for its first request, whatever the route. Used for the route handlers
/// here and for the cron steps most runs skip.
pub(crate) type Boxed<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// A route handler's future; only the route that runs gets compiled.
type Handler<'a> = Boxed<'a, ApiResult>;

/// Refuses plain `http://` requests except on loopback (`localhost`,
/// `127.0.0.1`, `[::1]`), which `wrangler dev` and the local e2e suite use.
pub fn require_https(raw_url: &str) -> Result<(), ApiError> {
    let Some((scheme, rest)) = raw_url.split_once("://") else {
        return Err(ApiError::bad_request("HTTPS is required"));
    };
    if scheme.eq_ignore_ascii_case("https") {
        return Ok(());
    }
    if scheme.eq_ignore_ascii_case("http") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let bare = if let Some(v6) = host.strip_prefix('[') {
            v6.split_once(']').map_or(host, |(addr, _)| addr)
        } else {
            host.split_once(':').map_or(host, |(name, _)| name)
        };
        if bare.eq_ignore_ascii_case("localhost") || bare == "127.0.0.1" || bare == "::1" {
            return Ok(());
        }
    }
    Err(ApiError::bad_request("HTTPS is required"))
}

async fn dispatch(req: Request, env: Env, ctx: &Context) -> ApiResult {
    let raw_url = req.inner().url();
    require_https(&raw_url)?;
    let path = req.path();
    let route = resolve(req.method().as_ref(), &path)?;
    auth::require(route.access(), &req, &env)?;
    let handler: Handler<'_> = match route {
        Route::Ingest => Box::pin(ingest::handle(req, env, ctx)),
        Route::Latest => {
            let query = read::query_of_url(&raw_url).to_owned();
            Box::pin(read::latest(query, env, ctx))
        }
        Route::Alerts => Box::pin(read::alerts(req, env, ctx)),
        Route::RulesList => Box::pin(rules::list(req, env, ctx)),
        Route::RulePut(id) => {
            let id = parse_rule_id(id)?;
            Box::pin(rules::put(req, env, ctx, id))
        }
        Route::RuleDelete(id) => {
            let id = parse_rule_id(id)?;
            Box::pin(rules::delete(req, env, ctx, id))
        }
        Route::AlertTest => Box::pin(rules::test(req, env, ctx)),
        Route::Health => return health(),
    };
    handler.await
}

/// `GET /healthz`: the Worker runs. Touches nothing and returns no data.
fn health() -> ApiResult {
    error::static_json(200, r#"{"status":"ok"}"#)
}

#[event(scheduled)]
async fn scheduled(event: ScheduledEvent, env: Env, ctx: ScheduleContext) {
    cron::run(event, env, ctx).await;
}
