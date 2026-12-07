//! Cloudflare Worker of the air-quality monitor (design: docs/backend-design.html).
//!
//! The fetch entry resolves the route, checks credentials for the route's
//! access level, then calls the handler. Every error, including an unknown
//! path, goes out in the single error format; the entry never returns `Err`.
//!
//! Layout:
//! - `http`: routing, authentication and unified API errors;
//! - `routes`: HTTP route handlers (`ingest`, `read`, `rules`);
//! - `jobs`: scheduled cron job;
//! - `integrations`: outbound Pushover delivery and Grafana forwarding;
//! - `storage`: D1 database helpers and row decoding.

use std::future::Future;
use std::pin::Pin;

use worker::web_sys::Response as RawResponse;
use worker::{event, Context, Env, Request, ScheduleContext, ScheduledEvent};

pub mod http;
pub mod integrations;
pub mod jobs;
pub(crate) mod js;
pub mod routes;
pub mod storage;

pub use http::router::{parse_rule_id, path_of_url, require_https, resolve, Route};
pub use http::{auth, error};
pub use integrations::{forward, notify, pushover};
pub use jobs::cron;
pub use routes::{ingest, read, rules};
pub use storage::db;

use error::ApiResult;

#[event(fetch)]
async fn fetch(req: Request, env: Env, ctx: Context) -> worker::Result<RawResponse> {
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

async fn dispatch(req: Request, env: Env, ctx: &Context) -> ApiResult {
    let raw_url = req.inner().url();
    require_https(&raw_url)?;
    let path = path_of_url(&raw_url);
    let route = resolve(req.method().as_ref(), path)?;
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
