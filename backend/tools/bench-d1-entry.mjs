// Bench-only entry module for tools/bench-d1.mjs; never deployed, never used
// by `wrangler dev` with the project's own wrangler.jsonc.
//
// It runs the built Worker (crates/worker/build/index.js) unchanged, with two
// things around it:
// - env.DB is wrapped: every query (a `batch()` counts as one, as on D1) is
//   counted, with the `rows_read` / `rows_written` D1 reports in each result's
//   `meta`, and the text of every statement is kept for EXPLAIN QUERY PLAN;
// - ctx.waitUntil is wrapped, so the harness can wait until the work the
//   Worker does after its answer (notifications) has finished.
// The tally is read and reset with GET /__bench/d1 (no credentials; the
// harness binds the dev server to 127.0.0.1 only); GET /__bench/pending gives
// only the number of unfinished waitUntil promises (cheap, for profiling).

import Worker from "../crates/worker/build/index.js";

let usage = fresh();
let pending = 0;
const statements = new Map(); // SQL text -> times prepared

function fresh() {
  return { queries: 0, rows_read: 0, rows_written: 0, log: [] };
}

function record(kind, sqls, results) {
  usage.queries += 1;
  const entry = { kind, statements: [] };
  sqls.forEach((sql, i) => {
    const meta = results?.[i]?.meta ?? {};
    const read = meta.rows_read ?? 0;
    const written = meta.rows_written ?? 0;
    usage.rows_read += read;
    usage.rows_written += written;
    entry.statements.push({ sql, rows_read: read, rows_written: written, changes: meta.changes ?? null });
  });
  usage.log.push(entry);
}

// workers-rs checks that the binding's constructor is named D1Database.
class D1Database {
  constructor(real) {
    this.real = real;
  }
  prepare(sql) {
    statements.set(sql, (statements.get(sql) ?? 0) + 1);
    return new D1PreparedStatement(this.real.prepare(sql), sql);
  }
  async batch(list) {
    const sqls = list.map((s) => s.sql);
    try {
      const results = await this.real.batch(list.map((s) => s.real));
      record("batch", sqls, results);
      return results;
    } catch (err) {
      record("batch (failed)", sqls, null);
      throw err;
    }
  }
}

class D1PreparedStatement {
  constructor(real, sql) {
    this.real = real;
    this.sql = sql;
  }
  bind(...values) {
    return new D1PreparedStatement(this.real.bind(...values), this.sql);
  }
}
for (const method of ["all", "run", "raw"]) {
  D1PreparedStatement.prototype[method] = async function (...args) {
    try {
      const result = await this.real[method](...args);
      // `raw()` returns rows only; D1 gives no meta there.
      record(method, [this.sql], [method === "raw" ? {} : result]);
      return result;
    } catch (err) {
      record(`${method} (failed)`, [this.sql], null);
      throw err;
    }
  };
}
D1PreparedStatement.prototype.first = async function (...args) {
  // `first()` has no meta either; run it through `all()` to see the rows read.
  const result = await this.real.all();
  record("first", [this.sql], [result]);
  const row = result.results?.[0] ?? null;
  return args.length ? (row?.[args[0]] ?? null) : row;
};

function wrapEnv(env) {
  const wrapped = Object.create(env);
  Object.defineProperty(wrapped, "DB", { value: new D1Database(env.DB), enumerable: true });
  return wrapped;
}

function wrapCtx(ctx) {
  return {
    waitUntil(promise) {
      pending += 1;
      ctx.waitUntil(Promise.resolve(promise).finally(() => (pending -= 1)));
    },
    passThroughOnException() {
      ctx.passThroughOnException?.();
    },
    get props() {
      return ctx.props;
    },
  };
}

// The prototype methods of the Worker's entrypoint class read `this.env` and
// `this.ctx` only, so they run against the wrapped ones directly.
const inner = Worker.prototype;

export default {
  async fetch(request, env, ctx) {
    const url = new URL(request.url);
    if (url.pathname === "/__bench/pending") return new Response(String(pending));
    if (url.pathname === "/__bench/d1") {
      const body = { pending, ...usage, sql: [...statements.keys()] };
      if (url.searchParams.has("reset")) usage = fresh();
      return Response.json(body);
    }
    return inner.fetch.call({ env: wrapEnv(env), ctx: wrapCtx(ctx) }, request);
  },
  async scheduled(controller, env, ctx) {
    return inner.scheduled.call({ env: wrapEnv(env), ctx: wrapCtx(ctx) }, controller);
  },
};
