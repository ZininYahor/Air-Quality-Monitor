//! Small JS helpers bundled in a single `wasm_bindgen(inline_js)` snippet so
//! hot paths (D1 batches, JSON responses, Grafana env lookup) cross the
//! wasm↔JS boundary once instead of per header/column/binding.

use wasm_bindgen::prelude::*;
use worker::js_sys::Promise;

#[wasm_bindgen(inline_js = "
export function d1_batch_json(db, specJson) {
  const specs = JSON.parse(specJson);
  const stmts = specs.map(([sql, params]) =>
    params.length ? db.prepare(sql).bind(...params) : db.prepare(sql)
  );
  return db.batch(stmts).then((res) => JSON.stringify(res));
}
export function d1_query_json(db, sql, paramsJson, isRun) {
  const params = paramsJson ? JSON.parse(paramsJson) : null;
  const stmt = params && params.length ? db.prepare(sql).bind(...params) : db.prepare(sql);
  const p = isRun ? stmt.run() : stmt.all();
  return p.then((res) => JSON.stringify(res));
}
export function json_response(status, body, contentLength) {
  const headers = {
    'content-type': 'application/json',
    'cache-control': 'no-store',
  };
  if (contentLength >= 0) {
    headers['content-length'] = String(contentLength);
  }
  return new Response(body, { status, headers });
}
export function empty_response(status) {
  return new Response(null, { status });
}
export function plain_error_response() {
  return new Response('internal error', { status: 500 });
}
export function grafana_env(env) {
  const s = (k) => {
    const v = env[k];
    if (v === undefined || v === null) return null;
    const t = String(v);
    return t.trim().length ? t : null;
  };
  const e = s('GRAFANA_ENDPOINT');
  const u = s('GRAFANA_USERNAME');
  const p = s('GRAFANA_PASSWORD');
  if (!e && !u && !p) return null;
  if (!e || !u || !p) return '';
  return JSON.stringify([e, u, p]);
}
")]
extern "C" {
    #[wasm_bindgen(catch)]
    pub fn d1_batch_json(db: &JsValue, spec_json: &str) -> Result<Promise, JsValue>;

    #[wasm_bindgen(catch)]
    pub fn d1_query_json(
        db: &JsValue,
        sql: &str,
        params_json: Option<&str>,
        is_run: bool,
    ) -> Result<Promise, JsValue>;

    pub fn json_response(status: u16, body: &str, content_length: i32) -> JsValue;
    pub fn empty_response(status: u16) -> JsValue;
    pub fn plain_error_response() -> JsValue;
    pub fn grafana_env(env: &JsValue) -> Option<String>;
}
