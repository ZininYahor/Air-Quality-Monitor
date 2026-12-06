#!/usr/bin/env node
// D1 cost per route and per cron run, against the local dev server with a
// database pre-filled with 30 days of samples. No dependencies.
//
//   sh tools/dev-shell.sh node tools/bench-d1.mjs [options]     (or: npm run bench:d1)
//
// Assumes the Worker is already built (`sh tools/dev-shell.sh npm run build`);
// it runs that build as it is and never builds itself.
//
// What it does (local only, like tools/e2e.mjs):
// - Writes a bench-only Wrangler config into a fresh temporary folder: main is
//   tools/bench-d1-entry.mjs, which runs the built Worker unchanged and wraps
//   env.DB to count queries and the rows_read / rows_written D1 reports in
//   each result's meta. The project's wrangler.jsonc, .dev.vars and
//   .wrangler/state are not touched.
// - Applies migrations/ to a temporary D1 (--persist-to), then fills it while
//   no server runs: one device, 51,840 samples (30 days, one every 50 s, the
//   newest 5 minutes old) and 72 samples (one hour) past the 30-day retention,
//   for the hourly cleanup to delete.
// - Starts the Pushover stub and `wrangler dev --test-scheduled` with random
//   secrets (--var), runs the scenarios one by one, and reads the tally after
//   each (after the work the Worker does past its answer has finished).
// - Cron runs: checks the wrapper's tally against the Worker's own log line.
// - After the server stops: EXPLAIN QUERY PLAN for every distinct SQL text the
//   Worker prepared (node:sqlite on the same file), flagging full table scans,
//   and lists the SQL constants in crates/worker/src that no scenario used.
// - Prints a table and a per-day projection against the Workers Free D1
//   limits (5,000,000 rows read, 100,000 rows written per day; 50 queries per
//   invocation, a batch counting as one:
//   https://developers.cloudflare.com/d1/platform/limits/ and
//   https://developers.cloudflare.com/d1/platform/pricing/).
//
// Local D1 (miniflare) counts rows with the same SQLite cursor counters as the
// Durable Object storage D1 runs on; Cloudflare's numbers can still differ.
//
// Options (environment variable in brackets):
//   --port 8860            Worker HTTP port                   [BENCH_PORT]
//   --pushover-port 8861   Pushover stub                      [BENCH_PUSHOVER_PORT]
//   --inspector-port 9360  inspector port of wrangler dev     [BENCH_INSPECTOR_PORT]
//   --tmp-dir <dir>        parent of the temporary folder (default: the OS temp folder)
//   --json <path>          write the results
//   --keep                 keep the temporary folder (database, logs)
//   --profile              also measure CPU inside workerd (below)
//   --warm 20              with --profile: repeats per route for the warm numbers
//   --cold 3               with --profile: fresh dev servers per first-request kind
//
// --profile: CPU inside workerd, from V8's CPU profiler over the inspector
// port (Chrome DevTools Protocol, Profiler.start / Profiler.stop). CPU is the
// profile's time minus "(idle)"; it is split into wasm functions, JS (the
// wasm-bindgen / workers-rs glue and this harness's wrapper), "(program)"
// (V8 outside any JS or wasm frame) and GC. A lazy wasm compile is charged
// to the frame that makes the function's first call. The warm figures
// average --warm repeats. Three parts:
//   - every scenario above gets its CPU (one run, so rough);
//   - warm: --warm repeats of each route in the same isolate, with the
//     client's wall time per request (median, slowest);
//   - fresh isolate: --cold new dev servers per kind (healthz, a quiet packet,
//     GET /v1/latest), each profiled from before its first request. The
//     isolate's start-up (wasm compile, instantiate) happens before the
//     profiler attaches and is not included; tools/bench-startup.mjs covers it.
// These are CPU samples of local workerd on this machine, not Cloudflare's
// cpuTime, and they are coarse: workerd's sampler often leaves gaps of 5-30 ms
// between samples (reported as "longest sample"), and one sample's whole gap
// is charged to the frame it caught. Trust the split by function of a fresh
// isolate's first request (which function's first call is expensive) more
// than any single number; compare builds with tools/bench-startup.mjs.

import { spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

const backendDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const WRANGLER = path.join(backendDir, "node_modules", "wrangler", "bin", "wrangler.js");
const FIXTURE = path.join(backendDir, "crates", "otlp", "tests", "fixtures", "full_packet.json");
const BUILD = path.join(backendDir, "crates", "worker", "build", "index.js");
const ENTRY = path.join(backendDir, "tools", "bench-d1-entry.mjs");

const { values: opts } = parseArgs({
  options: {
    port: { type: "string", default: process.env.BENCH_PORT ?? "8860" },
    "pushover-port": { type: "string", default: process.env.BENCH_PUSHOVER_PORT ?? "8861" },
    "inspector-port": { type: "string", default: process.env.BENCH_INSPECTOR_PORT ?? "9360" },
    "tmp-dir": { type: "string" },
    json: { type: "string" },
    keep: { type: "boolean", default: false },
    profile: { type: "boolean", default: false },
    warm: { type: "string", default: "20" },
    cold: { type: "string", default: "3" },
  },
});

const PORT = {
  worker: Number(opts.port),
  pushover: Number(opts["pushover-port"]),
  inspector: Number(opts["inspector-port"]),
};

// Random per run; passed with --var, never printed.
const rand = () => randomBytes(12).toString("hex");
const S = { ingest: rand(), read: rand(), admin: rand(), pushoverToken: rand(), pushoverUser: rand() };

const DAY_S = 86_400;
const SAMPLE_EVERY_S = 50;
const DAYS = 30;
const PREFILL_ROWS = (DAYS * DAY_S) / SAMPLE_EVERY_S; // 51,840
const PAST_RETENTION_ROWS = 3600 / SAMPLE_EVERY_S; // 72
const PACKETS_PER_DAY = DAY_S / SAMPLE_EVERY_S; // 1,728
const CRON_RUNS_PER_DAY = DAY_S / 300; // 288
const LIMITS = { rows_read_per_day: 5_000_000, rows_written_per_day: 100_000, queries_per_invocation: 50 };

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const nowS = () => Math.floor(Date.now() / 1000);
const ANSI = /\x1b\[[0-9;]*[A-Za-z]/g;

// ---------------------------------------------------------------------------
// Processes and HTTP (the same small helpers as tools/e2e.mjs)
// ---------------------------------------------------------------------------

const running = new Set();
let tmpDir = null;

class Proc {
  constructor(name, args, logPath) {
    this.name = name;
    this.logPath = logPath;
    const log = fs.openSync(logPath, "a");
    this.child = spawn(process.execPath, args, {
      cwd: backendDir,
      detached: true,
      stdio: ["ignore", log, log],
      env: { ...process.env, WRANGLER_SEND_METRICS: "false", NO_COLOR: "1", FORCE_COLOR: "0" },
    });
    fs.closeSync(log);
    this.exited = false;
    this.done = new Promise((resolve) => {
      this.child.on("exit", (code, signal) => {
        this.exited = true;
        this.exitInfo = signal ?? `code ${code}`;
        resolve();
      });
    });
    running.add(this);
  }
  log() {
    try {
      return fs.readFileSync(this.logPath, "utf8").replace(ANSI, "");
    } catch {
      return "";
    }
  }
  async stop() {
    const pid = this.child.pid;
    if (!this.exited) {
      signalGroup(pid, "SIGTERM");
      await Promise.race([this.done, sleep(8000)]);
    }
    signalGroup(pid, "SIGKILL");
    await Promise.race([this.done, sleep(2000)]);
    running.delete(this);
  }
}

function signalGroup(pid, signal) {
  try {
    process.kill(-pid, signal);
  } catch {
    // already gone
  }
}

process.on("exit", () => {
  for (const proc of running) signalGroup(proc.child.pid, "SIGKILL");
});

function portBusy(port) {
  return new Promise((resolve) => {
    const server = net.createServer();
    server.once("error", () => resolve(true));
    server.once("listening", () => server.close(() => resolve(false)));
    server.listen(port, "127.0.0.1");
  });
}

function portAnswers(port) {
  return new Promise((resolve) => {
    const socket = net.connect(port, "127.0.0.1");
    socket.once("connect", () => {
      socket.destroy();
      resolve(true);
    });
    socket.once("error", () => resolve(false));
  });
}

async function waitFor(fn, { timeout = 8000, interval = 100 } = {}) {
  const end = Date.now() + timeout;
  for (;;) {
    const value = await fn();
    if (value) return value;
    if (Date.now() >= end) return value;
    await sleep(interval);
  }
}

function runToEnd(args, timeoutMs = 120000) {
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, args, {
      cwd: backendDir,
      stdio: ["ignore", "pipe", "pipe"],
      env: { ...process.env, WRANGLER_SEND_METRICS: "false", NO_COLOR: "1", FORCE_COLOR: "0" },
    });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (c) => (stdout += c));
    child.stderr.on("data", (c) => (stderr += c));
    const timer = setTimeout(() => child.kill("SIGKILL"), timeoutMs);
    child.on("close", (code) => {
      clearTimeout(timer);
      if (code === 0) resolve(stdout);
      else reject(new Error(`wrangler exited with ${code}: ${(stderr || stdout).replace(ANSI, "").slice(-600)}`));
    });
  });
}

function request(port, method, urlPath, { headers = {}, body } = {}) {
  return new Promise((resolve, reject) => {
    const started = performance.now();
    const h = { ...headers };
    let payload = null;
    if (body !== undefined) {
      payload = Buffer.from(typeof body === "string" ? body : JSON.stringify(body));
      if (typeof body === "object") h["content-type"] = "application/json";
      h["content-length"] = String(payload.length);
    }
    const req = http.request({ host: "127.0.0.1", port, method, path: urlPath, headers: h, agent: false }, (res) => {
      const parts = [];
      res.on("data", (c) => parts.push(c));
      res.on("end", () => {
        const text = Buffer.concat(parts).toString("utf8");
        let json = null;
        try {
          json = JSON.parse(text);
        } catch {
          // not JSON
        }
        resolve({ status: res.statusCode, text, json, ms: performance.now() - started });
      });
    });
    req.setTimeout(30000, () => req.destroy(new Error("request timeout")));
    req.on("error", reject);
    if (payload) req.write(payload);
    req.end();
  });
}

const worker = (method, urlPath, options) => request(PORT.worker, method, urlPath, options);
const basic = (password) => `Basic ${Buffer.from(`device:${password}`).toString("base64")}`;
const bearer = (token) => `Bearer ${token}`;
const get = (urlPath) => worker("GET", urlPath, { headers: { authorization: bearer(S.read) } });
const admin = (method, urlPath, body) => worker(method, urlPath, { headers: { authorization: bearer(S.admin) }, body });
const stubMode = (mode) => request(PORT.pushover, "PUT", "/__stub/mode", { body: mode });
const stubCount = async () => (await request(PORT.pushover, "GET", "/__stub/requests")).json?.length ?? 0;

// ---------------------------------------------------------------------------
// CPU profile over the inspector port (--profile)
// ---------------------------------------------------------------------------

class Inspector {
  static async connect(port) {
    const list = await request(port, "GET", "/json");
    const url = list.json?.[0]?.webSocketDebuggerUrl;
    if (!url) throw new Error(`no inspector target on port ${port}`);
    // Wrangler's inspector proxy accepts local origins only.
    const ws = new WebSocket(url, { headers: { Origin: "http://localhost" } });
    await new Promise((resolve, reject) => {
      ws.onopen = resolve;
      ws.onerror = () => reject(new Error("inspector WebSocket failed"));
    });
    const inspector = new Inspector(ws);
    await inspector.send("Profiler.enable");
    return inspector;
  }
  constructor(ws) {
    this.ws = ws;
    // Far above the ids the proxy uses for its own messages to the runtime.
    this.id = 1_000_000;
    this.waiting = new Map();
    ws.onmessage = (message) => {
      const data = JSON.parse(message.data);
      if (process.env.BENCH_DEBUG && !String(data.method).startsWith("Debugger.")) console.log("inspector:", String(message.data).slice(0, 200));
      // Our ids only; workerd answers some Profiler commands with a copy of
      // the command instead of a `result`.
      if (data.id && this.waiting.has(data.id)) {
        this.waiting.get(data.id)(data);
        this.waiting.delete(data.id);
      }
    };
  }
  send(method, params = {}) {
    return new Promise((resolve, reject) => {
      const id = ++this.id;
      const timer = setTimeout(() => reject(new Error(`inspector: no answer to ${method}`)), 20000);
      this.waiting.set(id, (data) => {
        clearTimeout(timer);
        if (data.error) reject(new Error(`inspector: ${method}: ${JSON.stringify(data.error)}`));
        else resolve(data.result);
      });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }
  start() {
    return this.send("Profiler.start");
  }
  async stop() {
    return summarizeProfile((await this.send("Profiler.stop")).profile);
  }
  close() {
    this.ws.close();
  }
}

const WASM_NAME = /\[[0-9a-f]{16}\]::|^wasm-function|^js-to-wasm|^wasm-to-js|^__wbindgen|^__wbg_/;

// Self time by category and by function; CPU = all but "(idle)".
function summarizeProfile(profile) {
  const nodes = new Map(profile.nodes.map((n) => [n.id, n]));
  const cat = { wasm_us: 0, js_us: 0, program_us: 0, gc_us: 0, idle_us: 0 };
  const byFunction = new Map();
  // The longest single interval spent on one non-idle frame: a stall (for
  // example a long compile on the isolate's thread) shows up here.
  let longest = { us: 0, name: null };
  profile.samples.forEach((id, i) => {
    const dt = profile.timeDeltas[i] ?? 0;
    const frame = nodes.get(id).callFrame;
    const name = frame.functionName || "(anonymous)";
    if (name === "(idle)") cat.idle_us += dt;
    else if (name === "(program)") cat.program_us += dt;
    else if (name === "(garbage collector)") cat.gc_us += dt;
    // workerd gives wasm frames no wasm:// URL; the names tell them apart
    // (Rust paths carry the crate hash; the stubs between JS and wasm too).
    else if (frame.url?.startsWith("wasm://") || WASM_NAME.test(name)) cat.wasm_us += dt;
    else cat.js_us += dt;
    if (name !== "(idle)") byFunction.set(name, (byFunction.get(name) ?? 0) + dt);
    if (name !== "(idle)" && dt > longest.us) longest = { us: dt, name: name.slice(0, 120) };
  });
  const cpu_us = cat.wasm_us + cat.js_us + cat.program_us + cat.gc_us;
  const top = [...byFunction.entries()].sort((a, b) => b[1] - a[1]).slice(0, 8).map(([name, us]) => ({ name: name.slice(0, 120), us }));
  return { cpu_us, ...cat, samples: profile.samples.length, longest, top };
}

const ms = (us) => (us / 1000).toFixed(1);
const cpuText = (p) => `cpu ${ms(p.cpu_us)} ms (wasm ${ms(p.wasm_us)}, js ${ms(p.js_us)}, program ${ms(p.program_us)}, gc ${ms(p.gc_us)})`;

let inspector = null;

// ---------------------------------------------------------------------------
// Packets
// ---------------------------------------------------------------------------

const FIXTURE_JSON = JSON.parse(fs.readFileSync(FIXTURE, "utf8"));

// The fixture with sample time `ts`; `pm25` sets pm2_5_mass, `dropPm25`
// leaves it out, `device` changes device_id.
function packet({ ts, pm25, dropPm25 = false, device } = {}) {
  const doc = structuredClone(FIXTURE_JSON);
  const scope = doc.resourceMetrics[0].scopeMetrics[0];
  scope.metrics = scope.metrics.filter((m) => !(dropPm25 && m.name === "pm2_5_mass"));
  for (const metric of scope.metrics) {
    const point = metric.gauge.dataPoints[0];
    point.timeUnixNano = `${ts}000000000`;
    if (metric.name === "pm2_5_mass" && pm25 !== undefined) point.asDouble = pm25;
    if (device) point.attributes.find((a) => a.key === "device_id").value.stringValue = device;
  }
  return JSON.stringify(doc);
}

const ingest = (body) =>
  worker("POST", "/otlp/v1/metrics", { headers: { authorization: basic(S.ingest), "content-type": "application/json" }, body });

// A scheduled run at `minute` of the current hour (cleanup only in minutes 0-4).
function cron(minute) {
  const hour = Math.floor(Date.now() / 3600000) * 3600000;
  return worker("GET", `/cdn-cgi/local/scheduled?cron=*/5+*+*+*+*&time=${hour + minute * 60000}`);
}

// ---------------------------------------------------------------------------
// Database file: pre-fill and EXPLAIN QUERY PLAN
// ---------------------------------------------------------------------------

function sqliteFile(stateDir) {
  const dir = path.join(stateDir, "v3", "d1", "miniflare-D1DatabaseObject");
  const files = fs.existsSync(dir) ? fs.readdirSync(dir).filter((f) => f.endsWith(".sqlite") && f !== "metadata.sqlite") : [];
  if (files.length !== 1) throw new Error(`expected one D1 database file in ${dir}, found ${files.length}`);
  return path.join(dir, files[0]);
}

const METRIC_COLUMNS = FIXTURE_JSON.resourceMetrics[0].scopeMetrics[0].metrics.map((m) => m.name);
const METRIC_VALUES = FIXTURE_JSON.resourceMetrics[0].scopeMetrics[0].metrics.map((m) => m.gauge.dataPoints[0].asDouble);

function prefill(file, newestTs) {
  const db = new DatabaseSync(file);
  try {
    const total = PREFILL_ROWS + PAST_RETENTION_ROWS;
    db.exec("BEGIN");
    db.prepare(
      "INSERT INTO devices (id, device_key, location, firmware, first_seen, last_seen, last_ts) VALUES (1, 'test-device', 'test_room', '1.0.0', ?, ?, ?)",
    ).run(newestTs - (total - 1) * SAMPLE_EVERY_S, newestTs, newestTs);
    db.prepare(
      `WITH RECURSIVE seq(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM seq WHERE i < ${total - 1})
       INSERT INTO samples (device_id, ts, ${METRIC_COLUMNS.join(", ")}, extra)
       SELECT 1, ${newestTs} - i * ${SAMPLE_EVERY_S}, ${METRIC_VALUES.join(", ")}, NULL FROM seq`,
    ).run();
    db.exec("COMMIT");
    return db.prepare("SELECT COUNT(*) AS n FROM samples").get().n;
  } finally {
    db.close();
  }
}

function explainAll(file, sqls) {
  const db = new DatabaseSync(file, { readOnly: true });
  try {
    return sqls.map((sql) => {
      try {
        const rows = db.prepare(`EXPLAIN QUERY PLAN ${sql}`).all();
        const plan = rows.map((r) => r.detail);
        const scans = plan.filter((d) => /^SCAN /.test(d) && !/^SCAN (CONSTANT ROW|\w+ VIRTUAL TABLE)/.test(d));
        return { sql, plan, full_scans: scans };
      } catch (err) {
        return { sql, plan: [], full_scans: [], error: String(err.message ?? err) };
      }
    });
  } finally {
    db.close();
  }
}

// SQL constants in crates/worker/src (`const NAME: &str = "..." ...;`), with
// Rust's `\` line continuations applied.
function sqlConstants() {
  const dir = path.join(backendDir, "crates", "worker", "src");
  const found = [];
  for (const file of fs.readdirSync(dir, { recursive: true }).filter((f) => f.endsWith(".rs"))) {
    const text = fs.readFileSync(path.join(dir, file), "utf8");
    const re = /const ([A-Z_]+(?:SQL|GUARD|RULES)): &str =\s*((?:"(?:[^"\\]|\\[\s\S])*"\s*)+);/g;
    for (const m of text.matchAll(re)) {
      const literal = m[2].trim().slice(1, -1).replace(/\\\n\s*/g, "").replace(/\\"/g, '"');
      found.push({ name: m[1], file: `crates/worker/src/${file}`, sql: literal });
    }
  }
  return found;
}

// ---------------------------------------------------------------------------
// Server
// ---------------------------------------------------------------------------

function benchConfig(dir) {
  const main = fs.readFileSync(path.join(backendDir, "wrangler.jsonc"), "utf8");
  const date = /"compatibility_date"\s*:\s*"([^"]+)"/.exec(main)?.[1];
  if (!date) throw new Error("compatibility_date not found in wrangler.jsonc");
  const config = {
    name: "aqm-bench-d1",
    main: ENTRY,
    compatibility_date: date,
    d1_databases: [{ binding: "DB", database_name: "aqm", migrations_dir: path.join(backendDir, "migrations") }],
    triggers: { crons: ["*/5 * * * *"] },
    send_metrics: false,
  };
  const file = path.join(dir, "wrangler.bench.json");
  fs.writeFileSync(file, `${JSON.stringify(config, null, 2)}\n`);
  return file;
}

let workerProc = null;

async function startWorker(config, stateDir, { noRequest = false, label = "" } = {}) {
  const vars = {
    INGEST_PASSWORD: S.ingest,
    READ_TOKEN: S.read,
    ADMIN_TOKEN: S.admin,
    PUSHOVER_TOKEN: S.pushoverToken,
    PUSHOVER_USER: S.pushoverUser,
    PUSHOVER_URL: `http://127.0.0.1:${PORT.pushover}/1/messages.json`,
    GRAFANA_ENDPOINT: "",
    GRAFANA_USERNAME: "",
    GRAFANA_PASSWORD: "",
  };
  const args = [
    WRANGLER, "dev", "--config", config, "--test-scheduled",
    "--ip", "127.0.0.1", "--port", String(PORT.worker), "--inspector-port", String(PORT.inspector),
    "--persist-to", stateDir, "--show-interactive-dev-session=false",
  ];
  for (const [name, value] of Object.entries(vars)) args.push("--var", `${name}:${value}`);
  workerProc = new Proc("worker", args, path.join(tmpDir, `worker${label}.log`));
  const ready = await waitFor(
    async () => {
      if (workerProc.exited) throw new Error(`wrangler dev exited early (${workerProc.exitInfo}):\n${workerProc.log().slice(-1500)}`);
      // A fresh-isolate measurement must not send a request before its own.
      if (noRequest) return /Ready on http/.test(workerProc.log()) && (await portAnswers(PORT.inspector));
      try {
        return (await worker("GET", "/healthz")).status === 200;
      } catch {
        return false;
      }
    },
    { timeout: 120000, interval: 500 },
  );
  if (!ready) throw new Error(`wrangler dev did not become ready in 120 s:\n${workerProc.log().slice(-1500)}`);
}

async function startStub() {
  const proc = new Proc("pushover stub", [path.join(backendDir, "tools", "pushover-stub.mjs"), "--port", String(PORT.pushover)], path.join(tmpDir, "pushover-stub.log"));
  const ready = await waitFor(async () => {
    try {
      return (await request(PORT.pushover, "GET", "/__stub/mode")).status === 200;
    } catch {
      return false;
    }
  });
  if (!ready) throw new Error("Pushover stub did not start");
  return proc;
}

// ---------------------------------------------------------------------------
// Scenarios
// ---------------------------------------------------------------------------

const results = [];

async function tally(reset = true) {
  // The work after the answer (notifications) runs under waitUntil.
  let body = null;
  await waitFor(
    async () => {
      body = (await request(PORT.worker, "GET", `/__bench/d1${reset ? "" : "?peek"}`)).json;
      return body && body.pending === 0;
    },
    { timeout: 15000, interval: 100 },
  );
  if (reset) await request(PORT.worker, "GET", "/__bench/d1?reset");
  return body;
}

const cronLogLine = (from) =>
  workerProc
    .log()
    .slice(from)
    .split("\n")
    .filter((l) => /cron \*\/5 .* D1 \d+ queries/.test(l))
    .pop();

// Waits for the work after the answer, with the cheap endpoint only.
async function settled() {
  await sleep(300);
  await waitFor(async () => (await request(PORT.worker, "GET", "/__bench/pending")).text === "0", { timeout: 15000, interval: 100 });
}

async function scenario(name, expectStatus, fn) {
  await tally(); // start from zero
  const logFrom = workerProc.log().length;
  if (inspector) await inspector.start();
  const res = await fn();
  await settled();
  const profile = inspector ? await inspector.stop() : null;
  const t = await tally();
  const entry = {
    name,
    status: res.status,
    ok: res.status === expectStatus,
    wall_ms: Math.round(res.ms * 10) / 10,
    queries: t.queries,
    rows_read: t.rows_read,
    rows_written: t.rows_written,
    statements: t.log,
  };
  if (profile) entry.profile = profile;
  if (name.startsWith("cron")) {
    const line = cronLogLine(logFrom) ?? "";
    const m = /D1 (\d+) queries, (\d+) rows read, (\d+) rows written/.exec(line);
    entry.worker_log = m ? { queries: +m[1], rows_read: +m[2], rows_written: +m[3] } : null;
    entry.matches_worker_log = Boolean(m) && +m[1] === t.queries && +m[2] === t.rows_read && +m[3] === t.rows_written;
    entry.log_line = line.replace(/^.*?(cron \*\/5)/, "$1");
  }
  results.push(entry);
  const check = entry.ok ? "" : `  UNEXPECTED STATUS (expected ${expectStatus})`;
  const logCheck = entry.worker_log === undefined ? "" : entry.matches_worker_log ? "  (= Worker log)" : "  (Worker log differs!)";
  console.log(`${name.padEnd(52)} ${String(res.status).padStart(3)}  ${String(t.queries).padStart(3)} q  ${String(t.rows_read).padStart(6)} read  ${String(t.rows_written).padStart(4)} written${logCheck}${check}${profile ? `  [${cpuText(profile)}]` : ""}`);
  return entry;
}

const RULES = {
  1: { kind: "threshold", metric: "pm2_5_mass", op: "gt", fire_at: 25, clear_at: 20, hold_s: 0, title: "PM2.5 высокий", priority: "high" },
  2: { kind: "threshold", metric: "pm10_mass", op: "gt", fire_at: 50, hold_s: 300, title: "PM10 высокий", priority: "high" },
  3: { kind: "threshold", metric: "temperature_celsius", op: "lt", fire_at: 16, hold_s: 600, title: "Холодно", priority: "normal" },
  4: { kind: "offline", hold_s: 600, title: "Датчик молчит", priority: "normal" },
  5: { kind: "missing", metric: "pm2_5_mass", hold_s: 300, title: "Нет PM2.5", priority: "normal" },
};

async function scenarios(t0) {
  // Sample times relative to the newest pre-filled sample t0 (5 minutes old
  // at fill time), so that every run reads the same rows.
  await scenario("rules: PUT, create", 201, () => admin("PUT", "/v1/alerts/rules/1", RULES[1]));
  await scenario("rules: PUT, replace (same body)", 200, () => admin("PUT", "/v1/alerts/rules/1", RULES[1]));
  for (const id of [2, 3, 4, 5]) {
    const res = await admin("PUT", `/v1/alerts/rules/${id}`, RULES[id]);
    if (res.status !== 201) throw new Error(`rule ${id}: ${res.status} ${res.text}`);
  }
  await scenario("rules: GET list (5 rules)", 200, () => admin("GET", "/v1/alerts/rules"));

  const quiet = packet({ ts: t0 + 25 });
  await scenario("ingest: quiet packet", 200, () => ingest(quiet));
  await scenario("ingest: duplicate packet", 200, () => ingest(quiet));
  await scenario("ingest: late packet (older than the newest)", 200, () => ingest(packet({ ts: t0 + 10 })));

  const pushes = await stubCount();
  await scenario("ingest: packet fires a rule (+ claim, send, record)", 200, async () => {
    const res = await ingest(packet({ ts: t0 + 50, pm25: 40 }));
    await waitFor(async () => (await stubCount()) > pushes, { timeout: 10000 });
    return res;
  });

  await scenario("read: GET /v1/latest (device seen last)", 200, () => get("/v1/latest"));
  await scenario("read: GET /v1/latest?device=test-device", 200, () => get("/v1/latest?device=test-device"));
  await scenario("read: GET /v1/alerts", 200, () => get("/v1/alerts"));

  await scenario("cron: normal run (nothing to do)", 200, () => cron(7));

  // A resolve event whose send fails: a retry candidate for the next run.
  await stubMode({ status: 500 });
  const failedPushes = await stubCount();
  await scenario("ingest: packet resolves a rule, Pushover 500", 200, async () => {
    const res = await ingest(packet({ ts: t0 + 100, pm25: 10 }));
    await waitFor(async () => (await stubCount()) > failedPushes, { timeout: 10000 });
    return res;
  });
  await stubMode({});
  await scenario("cron: run with a pending retry (sent now)", 200, () => cron(12));

  // pm2.5 gone for longer than the missing rule's hold_s (300 s).
  const setup = await ingest(packet({ ts: t0 + 410, dropPm25: true }));
  if (setup.status !== 200) throw new Error(`packet without pm2.5: ${setup.status}`);
  await scenario("cron: missing rule fires (no state row yet)", 200, () => cron(17));
  const back = await ingest(packet({ ts: t0 + 460 }));
  if (back.status !== 200) throw new Error(`packet with pm2.5: ${back.status}`);
  await scenario("cron: missing rule resolves (state row)", 200, () => cron(22));

  await scenario("cron: hourly cleanup run", 200, () => cron(2));

  await scenario("ingest: first packet of a new device", 200, () => ingest(packet({ ts: t0 + 470, device: "bench-new-device" })));
  await scenario("rules: DELETE", 204, () => admin("DELETE", "/v1/alerts/rules/2"));
}

// --profile: each route repeated in the same (by now warm) isolate.
const warmResults = [];

async function warmRoutes(t0, repeats) {
  let ts = t0 + 480;
  const routes = [
    ["GET /healthz", () => worker("GET", "/healthz")],
    ["POST /otlp/v1/metrics without credentials (401)", () => worker("POST", "/otlp/v1/metrics", { body: "{}" })],
    ["POST /otlp/v1/metrics quiet packet", () => ingest(packet({ ts: (ts += 1) }))],
    ["GET /v1/latest", () => get("/v1/latest")],
    ["GET /v1/alerts", () => get("/v1/alerts")],
    ["GET /v1/alerts/rules", () => admin("GET", "/v1/alerts/rules")],
  ];
  for (const [name, fn] of routes) {
    await fn(); // not counted: the first call of this route in this isolate
    await settled();
    await inspector.start();
    const walls = [];
    for (let i = 0; i < repeats; i++) walls.push((await fn()).ms);
    await settled();
    const p = await inspector.stop();
    const per = Object.fromEntries(Object.entries(p).filter(([k]) => k.endsWith("_us")).map(([k, v]) => [k, v / repeats]));
    const sorted = [...walls].sort((a, b) => a - b);
    const wall = { median_ms: sorted[Math.floor(sorted.length / 2)], max_ms: sorted[sorted.length - 1], slowest_request: walls.indexOf(sorted[sorted.length - 1]) + 1 };
    warmResults.push({ name, repeats, per_request: per, wall, longest_sample: p.longest, top: p.top });
    console.log(`warm  ${name.padEnd(50)} ${cpuText(per)} per request; wall median ${wall.median_ms.toFixed(1)} ms, max ${wall.max_ms.toFixed(1)} ms (request ${wall.slowest_request}); longest sample ${ms(p.longest.us)} ms`);
  }
}

// --profile: the first request of a fresh isolate, `count` dev servers per kind.
const coldResults = [];

async function coldRoutes(config, stateDir, count) {
  const kinds = [
    ["GET /healthz", () => worker("GET", "/healthz")],
    ["POST /otlp/v1/metrics quiet packet", () => ingest(packet({ ts: nowS() }))],
    ["GET /v1/latest", () => get("/v1/latest")],
  ];
  for (const [name, fn] of kinds) {
    const samples = [];
    for (let i = 0; i < count; i++) {
      await startWorker(config, stateDir, { noRequest: true, label: `-cold-${coldResults.length}-${i}` });
      const cold = await Inspector.connect(PORT.inspector);
      await cold.start();
      const res = await fn();
      await sleep(300);
      const p = await cold.stop();
      cold.close();
      await workerProc.stop();
      samples.push({ status: res.status, wall_ms: res.ms, ...p });
    }
    const cpu = samples.map((s) => s.cpu_us).sort((a, b) => a - b);
    coldResults.push({ name, samples });
    console.log(`fresh ${name.padEnd(50)} cpu ${cpu.map(ms).join(", ")} ms (statuses ${[...new Set(samples.map((s) => s.status))].join(",")}); e.g. ${cpuText(samples[0])}`);
  }
}

// ---------------------------------------------------------------------------
// Main
// ---------------------------------------------------------------------------

function perDay() {
  const by = Object.fromEntries(results.map((r) => [r.name, r]));
  const quiet = by["ingest: quiet packet"];
  const cronRun = by["cron: normal run (nothing to do)"];
  const cleanup = by["cron: hourly cleanup run"];
  if (!quiet || !cronRun || !cleanup) return null;
  // 288 runs a day, 24 of them with cleanup (the cleanup run also evaluates).
  const read = PACKETS_PER_DAY * quiet.rows_read + (CRON_RUNS_PER_DAY - 24) * cronRun.rows_read + 24 * cleanup.rows_read;
  const written = PACKETS_PER_DAY * quiet.rows_written + (CRON_RUNS_PER_DAY - 24) * cronRun.rows_written + 24 * cleanup.rows_written;
  return {
    assumption: `${PACKETS_PER_DAY} quiet packets, ${CRON_RUNS_PER_DAY - 24} normal cron runs, 24 cleanup runs; no reads by the app, no alerts`,
    rows_read: read,
    rows_written: written,
    rows_read_pct_of_limit: (read / LIMITS.rows_read_per_day) * 100,
    rows_written_pct_of_limit: (written / LIMITS.rows_written_per_day) * 100,
  };
}

async function main() {
  if (!process.env.AQM_DEV_SHELL) {
    console.error("Run this inside the dev shell:  sh tools/dev-shell.sh node tools/bench-d1.mjs");
    return 2;
  }
  if (!fs.existsSync(BUILD)) {
    console.error("The Worker is not built. Run first:  sh tools/dev-shell.sh npm run build");
    return 2;
  }
  for (const [name, port] of Object.entries(PORT)) {
    if (await portBusy(port)) {
      console.error(`Port ${port} (${name}) is busy; pick another with the options in the header of tools/bench-d1.mjs.`);
      return 2;
    }
  }

  tmpDir = fs.mkdtempSync(path.join(opts["tmp-dir"] ?? os.tmpdir(), "aqm-bench-d1-"));
  const stateDir = path.join(tmpDir, "state");
  console.log(`temporary folder: ${tmpDir}${opts.keep ? " (kept)" : ""}`);
  let report = null;
  try {
    const config = benchConfig(tmpDir);
    await runToEnd([WRANGLER, "d1", "migrations", "apply", "DB", "--local", "--config", config, "--persist-to", stateDir]);
    const file = sqliteFile(stateDir);
    const t0 = nowS() - 300;
    const rows = prefill(file, t0);
    console.log(`pre-filled: 1 device, ${rows} samples (${PREFILL_ROWS} in ${DAYS} days + ${PAST_RETENTION_ROWS} past retention)\n`);

    await startStub();
    await startWorker(config, stateDir);
    if (opts.profile) inspector = await Inspector.connect(PORT.inspector);
    console.log(`${"scenario".padEnd(52)} sts  queries  rows read  rows written`);
    await scenarios(t0);
    const sql = (await tally(false)).sql;
    if (opts.profile) {
      console.log("\nCPU inside local workerd (V8 profiler, ~1 ms sampling)");
      await warmRoutes(t0, Number(opts.warm));
      inspector.close();
      inspector = null;
      await workerProc.stop();
      await coldRoutes(config, stateDir, Number(opts.cold));
    }

    for (const proc of [...running]) await proc.stop();
    const explained = explainAll(file, sql);
    const constants = sqlConstants();
    const norm = (s) => s.replace(/\s+/g, " ").trim();
    const used = constants.map((c) => ({ ...c, used: sql.some((s) => norm(s).includes(norm(c.sql))) }));

    console.log("\nEXPLAIN QUERY PLAN (full scans flagged)");
    for (const e of explained) {
      const flag = e.error ? `error: ${e.error}` : e.full_scans.length ? `FULL SCAN: ${e.full_scans.join("; ")}` : "no full scan";
      console.log(`- ${norm(e.sql).slice(0, 150)}${norm(e.sql).length > 150 ? "..." : ""}\n    ${e.plan.join(" | ")}\n    → ${flag}`);
    }
    const unused = used.filter((c) => !c.used);
    console.log(`\nSQL constants in crates/worker/src: ${used.length}, used by a scenario: ${used.length - unused.length}${unused.length ? `; not used: ${unused.map((c) => c.name).join(", ")}` : ""}`);

    const day = perDay();
    if (day) {
      console.log(`\nper day (${day.assumption}):`);
      console.log(`  rows read    ${day.rows_read} (${day.rows_read_pct_of_limit.toFixed(2)} % of ${LIMITS.rows_read_per_day})`);
      console.log(`  rows written ${day.rows_written} (${day.rows_written_pct_of_limit.toFixed(2)} % of ${LIMITS.rows_written_per_day})`);
    }
    const maxQueries = Math.max(...results.map((r) => r.queries));
    console.log(`  most queries in one invocation: ${maxQueries} (limit ${LIMITS.queries_per_invocation})`);

    const bad = results.filter((r) => !r.ok || r.matches_worker_log === false);
    report = { prefill_rows: rows, limits: LIMITS, results, per_day: day, explain: explained, sql_constants: used };
    if (opts.profile) report.workerd_cpu = { warm: warmResults, fresh_isolate: coldResults };
    if (opts.json) {
      fs.writeFileSync(opts.json, `${JSON.stringify(report, null, 2)}\n`);
      console.log(`\nresults written to ${opts.json}`);
    }
    if (bad.length) {
      console.log(`\n${bad.length} scenarios had an unexpected status or a tally that differs from the Worker's log`);
      return 1;
    }
    return 0;
  } finally {
    for (const proc of [...running]) await proc.stop();
    const left = [];
    for (const [name, port] of Object.entries(PORT)) if (await portAnswers(port)) left.push(`${port} (${name})`);
    if (left.length) console.log(`still listening: ${left.join(", ")}`);
    if (!opts.keep) fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

let interrupted = false;
for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) {
  process.on(signal, () => {
    if (interrupted) return;
    interrupted = true;
    for (const proc of running) signalGroup(proc.child.pid, "SIGKILL");
    if (tmpDir && !opts.keep) fs.rmSync(tmpDir, { recursive: true, force: true });
    process.exit(130);
  });
}

main().then(
  (code) => process.exit(code),
  (err) => {
    console.error(`bench-d1 aborted: ${err.stack ?? err}`);
    process.exit(1);
  },
);
