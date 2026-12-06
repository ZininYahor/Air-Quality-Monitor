#!/usr/bin/env node
// End-to-end suite for the Worker on the local dev server. No dependencies.
//
//   sh tools/dev-shell.sh node tools/e2e.mjs [options]     (or: npm run test:e2e)
//
// Assumes the Worker is already built (`sh tools/dev-shell.sh npm run build`)
// and does not build it itself. Note that `wrangler dev` runs the build step
// from wrangler.jsonc on every start (a few seconds when nothing changed), so
// each of the five starts compiles whatever is in crates/ at that moment.
//
// What it does:
// - Keeps the local D1 database in a fresh temporary folder (never
//   .wrangler/state), applies migrations/ there, starts the Pushover stub, the
//   Grafana stub and `wrangler dev --test-scheduled`, and stops all of them
//   at the end, on failure and on Ctrl-C.
// - Does not touch .dev.vars. Secrets are random values generated per run and
//   passed with `wrangler dev --var`, which overrides .dev.vars and the
//   config's vars; they are never printed. A Grafana setting that "is not set"
//   is passed as an empty string (the Worker treats empty as unset).
// - Prints one line per check, then a count. Exit code 1 if any check failed.
//   "KNOWN-DIFF" lines are checks where the Worker does something else than the
//   suite's expectation; they count as failed.
//
// Local only: wrangler runs with local bindings, notifications and forwarding
// go to the stubs on 127.0.0.1. Nothing reaches Pushover, Grafana or Cloudflare.
//
// Options (environment variable in brackets):
//   --port 8850            Worker HTTP port                    [E2E_PORT]
//   --pushover-port 8851   Pushover stub                       [E2E_PUSHOVER_PORT]
//   --grafana-port 8852    Grafana stub                        [E2E_GRAFANA_PORT]
//   --inspector-port 9350  inspector port of wrangler dev      [E2E_INSPECTOR_PORT]
//   --only <text>          run only sections whose name contains <text>
//   --keep                 keep the temporary folder (database, logs)
//
// Sections (--only matches any part of a section name, e.g. --only routing):
//   main run (Grafana not configured): routing and errors; auth of the three
//   route classes; ingest limits, garbage, duplicates, unknown metrics,
//   "quiet packet writes two rows"; threshold rule (with and without hold_s,
//   bound to a device); offline and missing rules through the schedule; rules
//   API and validation; rule disabled or deleted while firing; Pushover
//   failing (500, dropped connection, 400); test notification; cleanup.
//   forwarding runs: all three Grafana settings set; each one missing in turn.
//
// Time model: the Worker takes the sample time from the packet unless it is
// more than 600 s away from the server clock, so packets are built with
// timestamps in the last few minutes (50 s apart, like the sensor).
// "Scheduled" runs are triggered through /cdn-cgi/local/scheduled; the run
// deletes old rows only when the scheduled time is in the first 5 minutes of
// an hour. D1 is read and changed with `wrangler d1 execute --local`.

import { spawn } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { isDeepStrictEqual, parseArgs } from "node:util";

// ---------------------------------------------------------------------------
// Setup
// ---------------------------------------------------------------------------

const backendDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const WRANGLER = path.join(backendDir, "node_modules", "wrangler", "bin", "wrangler.js");
const FIXTURE = path.join(backendDir, "crates", "otlp", "tests", "fixtures", "full_packet.json");
const BUILD = path.join(backendDir, "crates", "worker", "build", "index.js");

const { values: opts } = parseArgs({
  options: {
    port: { type: "string", default: process.env.E2E_PORT ?? "8850" },
    "pushover-port": { type: "string", default: process.env.E2E_PUSHOVER_PORT ?? "8851" },
    "grafana-port": { type: "string", default: process.env.E2E_GRAFANA_PORT ?? "8852" },
    "inspector-port": { type: "string", default: process.env.E2E_INSPECTOR_PORT ?? "9350" },
    only: { type: "string" },
    keep: { type: "boolean", default: false },
  },
});

const PORT = {
  worker: Number(opts.port),
  pushover: Number(opts["pushover-port"]),
  grafana: Number(opts["grafana-port"]),
  inspector: Number(opts["inspector-port"]),
};

// Random per run; passed to wrangler dev with --var, never printed.
const rand = () => randomBytes(12).toString("hex");
const S = {
  ingest: rand(),
  read: rand(),
  admin: rand(),
  pushoverToken: rand(),
  pushoverUser: rand(),
  grafanaUser: rand(),
  grafanaPassword: rand(),
};

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const nowS = () => Math.floor(Date.now() / 1000);

let tmpDir = null;
let stateDir = null;

// ---------------------------------------------------------------------------
// Checks
// ---------------------------------------------------------------------------

let passed = 0;
let failed = 0;
let knownDiffs = 0;

function show(value) {
  const text = JSON.stringify(value);
  return text === undefined ? String(value) : text.length > 260 ? `${text.slice(0, 260)}...` : text;
}

function report(name, good, detail, known) {
  if (good) {
    passed += 1;
    console.log(`ok   ${name}${known ? " (known difference is gone)" : ""}`);
  } else if (known) {
    failed += 1;
    knownDiffs += 1;
    console.log(`KNOWN-DIFF ${name}: ${detail} [${known}]`);
  } else {
    failed += 1;
    console.log(`FAIL ${name}: ${detail}`);
  }
}

function eq(name, actual, expected, known) {
  report(name, isDeepStrictEqual(actual, expected), `expected ${show(expected)}, got ${show(actual)}`, known);
}

function ok(name, condition, detail = "condition is false", known) {
  report(name, Boolean(condition), detail, known);
}

// ---------------------------------------------------------------------------
// Processes
// ---------------------------------------------------------------------------

const ANSI = /\x1b\[[0-9;]*[A-Za-z]/g;
const running = new Set();

class Proc {
  constructor(name, args, logPath) {
    this.name = name;
    this.logPath = logPath;
    const log = fs.openSync(logPath, "a");
    this.child = spawn(process.execPath, args, {
      cwd: backendDir,
      detached: true, // own process group: wrangler, workerd and helpers die together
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
    signalGroup(pid, "SIGKILL"); // stragglers of the group (workerd)
    await Promise.race([this.done, sleep(2000)]);
    running.delete(this);
  }
}

function signalGroup(pid, signal) {
  try {
    process.kill(-pid, signal);
  } catch {
    // group already gone
  }
}

function killAllNow() {
  for (const proc of running) signalGroup(proc.child.pid, "SIGKILL");
}

process.on("exit", killAllNow);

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

// Runs a command to the end; returns stdout. Used for wrangler d1 commands.
function runToEnd(args, timeoutMs = 90000) {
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

// ---------------------------------------------------------------------------
// HTTP
// ---------------------------------------------------------------------------

// A small client on node:http: no keep-alive (the server is restarted between
// phases) and full control of Content-Length / chunked bodies.
function request(port, method, urlPath, { headers = {}, body, chunks } = {}) {
  return new Promise((resolve, reject) => {
    const started = performance.now();
    const h = { ...headers };
    let payload = null;
    if (body !== undefined) {
      payload = Buffer.isBuffer(body) ? body : Buffer.from(typeof body === "string" ? body : JSON.stringify(body));
      if (typeof body === "object" && !Buffer.isBuffer(body) && !h["content-type"]) {
        h["content-type"] = "application/json";
      }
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
        resolve({ status: res.statusCode, headers: res.headers, text, json, ms: performance.now() - started });
      });
    });
    req.setTimeout(30000, () => req.destroy(new Error("request timeout")));
    let answered = false;
    req.on("response", () => (answered = true));
    req.on("error", (err) => {
      if (!answered) reject(err);
    });
    if (payload) req.write(payload);
    if (chunks) for (const chunk of chunks) req.write(chunk);
    req.end();
  });
}

const worker = (method, urlPath, options) => request(PORT.worker, method, urlPath, options);

const basic = (password, user = "device") => `Basic ${Buffer.from(`${user}:${password}`).toString("base64")}`;
const bearer = (token) => `Bearer ${token}`;

const get = (urlPath, token = S.read) =>
  worker("GET", urlPath, { headers: token === null ? {} : { authorization: bearer(token) } });

const admin = (method, urlPath, body) =>
  worker(method, urlPath, { headers: { authorization: bearer(S.admin) }, body });

function ingest(pkt, auth = basic(S.ingest)) {
  return worker("POST", "/otlp/v1/metrics", {
    headers: { authorization: auth, "content-type": "application/json" },
    body: pkt.body,
  });
}

// Stubs: control endpoints.
const stub = (port) => ({
  requests: async () => (await request(port, "GET", "/__stub/requests")).json ?? [],
  reset: async () => {
    await request(port, "DELETE", "/__stub/requests");
    await request(port, "PUT", "/__stub/mode", { body: {} });
  },
  mode: (mode) => request(port, "PUT", "/__stub/mode", { body: mode }),
});
const pushoverStub = stub(PORT.pushover);
const grafanaStub = stub(PORT.grafana);

// What reached the Pushover stub, without the keys.
async function pushed() {
  const requests = await pushoverStub.requests();
  return requests.map((r) => ({
    title: r.json?.title,
    message: r.json?.message,
    priority: r.json?.priority,
    timestamp: r.json?.timestamp,
    keys: r.json?.token === S.pushoverToken && r.json?.user === S.pushoverUser,
    path: r.path,
  }));
}

async function pushedCount() {
  return (await pushoverStub.requests()).length;
}

async function waitForPushes(count, timeout = 8000) {
  await waitFor(async () => (await pushedCount()) >= count, { timeout });
  return pushed();
}

// Waits long enough for work that runs after an answer to have started.
const settle = (ms = 1000) => sleep(ms);

async function alertsView() {
  const res = await get("/v1/alerts");
  return res.json ?? { active: [], events: [] };
}

// The stub sees a request before the Worker records the outcome on the event.
async function viewWhere(predicate, timeout = 8000) {
  let view = await alertsView();
  await waitFor(async () => predicate((view = await alertsView())), { timeout });
  return view;
}

// ---------------------------------------------------------------------------
// Packets
// ---------------------------------------------------------------------------

const FIXTURE_JSON = JSON.parse(fs.readFileSync(FIXTURE, "utf8"));
const FIXTURE_VALUES = Object.fromEntries(
  FIXTURE_JSON.resourceMetrics[0].scopeMetrics[0].metrics.map((m) => [m.name, m.gauge.dataPoints[0].asDouble]),
);

// A copy of the fixture with sample time `ts` (Unix seconds). `pm25` sets
// pm2_5_mass, `drop` removes metrics, `extra` adds metrics the schema does not
// know, `device` changes the device_id attribute. `values` is what GET
// /v1/latest should show for the known metrics.
function packet({ ts, pm25, drop = [], extra = {}, device } = {}) {
  const doc = structuredClone(FIXTURE_JSON);
  const scope = doc.resourceMetrics[0].scopeMetrics[0];
  const kept = [];
  const values = {};
  for (const metric of scope.metrics) {
    if (drop.includes(metric.name)) continue;
    const point = metric.gauge.dataPoints[0];
    point.timeUnixNano = `${ts}000000000`;
    if (metric.name === "pm2_5_mass" && pm25 !== undefined) point.asDouble = pm25;
    if (device) {
      const attr = point.attributes.find((a) => a.key === "device_id");
      attr.value.stringValue = device;
    }
    values[metric.name] = point.asDouble;
    kept.push(metric);
  }
  for (const [name, value] of Object.entries(extra)) {
    const clone = structuredClone(kept[0]);
    clone.name = name;
    clone.gauge.dataPoints[0].asDouble = value;
    kept.push(clone);
    values[name] = value;
  }
  scope.metrics = kept;
  return { body: JSON.stringify(doc), ts, values };
}

// The same body, padded with spaces to exactly `bytes` bytes.
function padded(pkt, bytes) {
  const size = Buffer.byteLength(pkt.body);
  return { ...pkt, body: pkt.body + " ".repeat(bytes - size) };
}

// ---------------------------------------------------------------------------
// D1 (local, through wrangler d1 execute) and the worker log
// ---------------------------------------------------------------------------

async function sql(command) {
  const out = await runToEnd([WRANGLER, "d1", "execute", "DB", "--local", "--persist-to", stateDir, "--json", "--command", command]);
  const parsed = JSON.parse(out.slice(out.indexOf("[")));
  return parsed.map((statement) => statement.results);
}

async function rows(command) {
  const results = await sql(command);
  return results[results.length - 1];
}

const count = async (table, where = "1") => (await rows(`SELECT COUNT(*) AS n FROM ${table} WHERE ${where}`))[0].n;

const RESET_SQL =
  "DELETE FROM alert_state; DELETE FROM alert_events; DELETE FROM alert_rules; DELETE FROM samples; DELETE FROM devices";

let currentWorker = null;
const workerLog = () => (currentWorker ? currentWorker.log() : "");

// Clean slate for one section: empty tables, Pushover stub forgotten. The
// Grafana stub is cleared only on request, so the main phase can check at its
// end that nothing was ever forwarded.
async function fresh(resetGrafana = false) {
  await settle(300);
  await sql(RESET_SQL);
  await pushoverStub.reset();
  if (resetGrafana) await grafanaStub.reset();
}

// Waits until the worker log, from offset `mark` on, matches `pattern`.
async function logMatches(mark, pattern, timeout = 4000) {
  await waitFor(() => pattern.test(workerLog().slice(mark)), { timeout, interval: 200 });
  return pattern.test(workerLog().slice(mark));
}

const cronLines = (mark) =>
  workerLog().slice(mark).split("\n").filter((l) => /cron /.test(l)).join(" | ");

// A scheduled run at `minute` (and second) of the current hour. Offline and
// missing rules and retries run every time; cleanup only in the first 5 minutes.
async function cron(minute = 7, second = 0) {
  const hour = Math.floor(Date.now() / 3600000) * 3600000;
  const time = hour + minute * 60000 + second * 1000;
  return worker("GET", `/cdn-cgi/local/scheduled?cron=*/5+*+*+*+*&time=${time}`);
}

// ---------------------------------------------------------------------------
// Rules
// ---------------------------------------------------------------------------

const THRESHOLD_RULE = {
  kind: "threshold",
  metric: "pm2_5_mass",
  op: "gt",
  fire_at: 25,
  clear_at: 20,
  hold_s: 0,
  title: "PM2.5 высокий",
  priority: "high",
};

async function putRule(id, body) {
  return admin("PUT", `/v1/alerts/rules/${id}`, body);
}

// ---------------------------------------------------------------------------
// Dev server lifecycle
// ---------------------------------------------------------------------------

function devVars(grafana) {
  return {
    INGEST_PASSWORD: S.ingest,
    READ_TOKEN: S.read,
    ADMIN_TOKEN: S.admin,
    PUSHOVER_TOKEN: S.pushoverToken,
    PUSHOVER_USER: S.pushoverUser,
    PUSHOVER_URL: `http://127.0.0.1:${PORT.pushover}/1/messages.json`,
    GRAFANA_ENDPOINT: grafana.endpoint ?? "",
    GRAFANA_USERNAME: grafana.username ?? "",
    GRAFANA_PASSWORD: grafana.password ?? "",
  };
}

async function startWorker(label, grafana) {
  const args = [
    WRANGLER, "dev", "--test-scheduled",
    "--ip", "127.0.0.1",
    "--port", String(PORT.worker),
    "--inspector-port", String(PORT.inspector),
    "--persist-to", stateDir,
    "--show-interactive-dev-session=false",
  ];
  for (const [name, value] of Object.entries(devVars(grafana))) args.push("--var", `${name}:${value}`);
  const proc = new Proc(`worker (${label})`, args, path.join(tmpDir, `worker-${label}.log`));
  currentWorker = proc;
  const ready = await waitFor(
    async () => {
      if (proc.exited) throw new Error(`wrangler dev exited early (${proc.exitInfo}):\n${proc.log().slice(-1500)}`);
      try {
        return (await worker("GET", "/healthz")).status === 200;
      } catch {
        return false;
      }
    },
    { timeout: 120000, interval: 500 },
  );
  if (!ready) throw new Error(`wrangler dev did not become ready in 120 s:\n${proc.log().slice(-1500)}`);
  return proc;
}

async function stopWorker() {
  if (!currentWorker) return;
  const proc = currentWorker;
  await proc.stop();
  // Keep the log readable for the final scan; only forget the handle.
  currentWorker = null;
  const gone = await waitFor(async () => !(await portAnswers(PORT.worker)), { timeout: 10000, interval: 200 });
  ok(`${proc.name}: stopped, port ${PORT.worker} is free`, gone);
}

// A phase is one dev-server run with fixed Grafana settings.
async function phase(label, grafana, body) {
  let started = null;
  const api = {
    // Runs one section; starts the server when the first section needs it.
    async section(name, fn) {
      if (opts.only && !name.includes(opts.only)) return;
      if (!started) {
        started = await startWorker(label, grafana);
        console.log(`-- worker (${label}) ready`);
      }
      console.log(`== ${name}`);
      try {
        await fn();
      } catch (err) {
        failed += 1;
        console.log(`FAIL ${name}: aborted: ${err.stack ?? err}`);
      }
    },
  };
  try {
    await body(api);
    if (started) {
      const text = started.log();
      ok(
        `worker (${label}): no panic or runtime error in its log`,
        !/panicked|RuntimeError|unreachable|Uncaught/i.test(text),
        text.split("\n").filter((l) => /panicked|RuntimeError|unreachable|Uncaught/i.test(l)).slice(0, 3).join(" | "),
      );
    }
  } finally {
    if (started) await stopWorker();
  }
}

// ---------------------------------------------------------------------------
// Sections: main phase (no Grafana)
// ---------------------------------------------------------------------------

async function mainPhase({ section }) {
  await section("routing: health, unknown path, wrong method", async () => {
    await fresh();
    const health = await worker("GET", "/healthz");
    eq("healthz needs no credentials", [health.status, health.json], [200, { status: "ok" }]);
    const unknown = await get("/v1/nothing");
    eq("unknown path: 404 not_found", [unknown.status, unknown.json?.error?.code], [404, "not_found"]);
    const unknownNoAuth = await worker("GET", "/");
    eq("unknown path, no credentials: 404", unknownNoAuth.status, 404);
    const wrongMethods = [
      ["GET", "/otlp/v1/metrics", "POST"],
      ["PUT", "/otlp/v1/metrics", "POST"],
      ["POST", "/v1/latest", "GET"],
      ["DELETE", "/v1/alerts", "GET"],
      ["POST", "/v1/alerts/rules", "GET"],
      ["GET", "/v1/alerts/test", "POST"],
      ["PATCH", "/v1/alerts/rules/1", "PUT, DELETE"],
      ["POST", "/healthz", "GET"],
    ];
    for (const [method, urlPath, allow] of wrongMethods) {
      const res = await worker(method, urlPath, { headers: { authorization: bearer(S.admin) } });
      eq(
        `wrong method ${method} ${urlPath}: 405, Allow ${allow}`,
        [res.status, res.json?.error?.code, res.headers.allow],
        [405, "method_not_allowed", allow],
      );
    }
  });

  await section("auth: ingest (HTTP Basic, device password)", async () => {
    await fresh();
    const pkt = packet({ ts: nowS() - 60 });
    const cases = [
      ["no credentials", undefined],
      ["wrong password", basic("wrong-password")],
      ["empty password", basic("")],
      ["the read token as password", basic(S.read)],
      ["the admin token as password", basic(S.admin)],
      ["the right password as a Bearer token", bearer(S.ingest)],
      ["garbage Authorization header", "Basic !!!not-base64!!!"],
    ];
    for (const [name, auth] of cases) {
      const res = await worker("POST", "/otlp/v1/metrics", {
        headers: auth ? { authorization: auth } : {},
        body: pkt.body,
      });
      eq(`ingest, ${name}: 401`, [res.status, res.json?.error?.code], [401, "unauthorized"]);
    }
    const challenge = await worker("POST", "/otlp/v1/metrics", { body: pkt.body });
    ok("ingest 401 carries a Basic challenge", /^Basic/i.test(challenge.headers["www-authenticate"] ?? ""));
    eq("nothing stored after the refused packets", await count("samples"), 0);
    const good = await ingest(pkt, basic(S.ingest, "any-user-name"));
    eq("ingest, right password (any user name): 200 {}", [good.status, good.json], [200, {}]);
    eq("one sample stored", await count("samples"), 1);
  });

  await section("auth: read routes (read or admin token)", async () => {
    await fresh();
    await ingest(packet({ ts: nowS() - 60 }));
    for (const route of ["/v1/latest", "/v1/alerts"]) {
      const cases = [
        ["no credentials", undefined],
        ["wrong token", bearer("wrong-token")],
        ["the device password as a token", bearer(S.ingest)],
        ["the read token as Basic", basic(S.read)],
      ];
      for (const [name, auth] of cases) {
        const res = await worker("GET", route, { headers: auth ? { authorization: auth } : {} });
        eq(`GET ${route}, ${name}: 401`, [res.status, res.json?.error?.code], [401, "unauthorized"]);
      }
      const challenge = await worker("GET", route);
      ok(`GET ${route} 401 carries a Bearer challenge`, /^Bearer/i.test(challenge.headers["www-authenticate"] ?? ""));
      eq(`GET ${route} with the read token: 200`, (await get(route, S.read)).status, 200);
      eq(`GET ${route} with the admin token: 200`, (await get(route, S.admin)).status, 200);
    }
  });

  await section("auth: admin routes (admin token only)", async () => {
    await fresh();
    await ingest(packet({ ts: nowS() - 60 }));
    const routes = [
      ["GET", "/v1/alerts/rules", undefined],
      ["PUT", "/v1/alerts/rules/1", THRESHOLD_RULE],
      ["DELETE", "/v1/alerts/rules/1", undefined],
      ["POST", "/v1/alerts/test", undefined],
    ];
    for (const [method, urlPath, body] of routes) {
      const cases = [
        ["no credentials", undefined],
        ["wrong token", bearer("wrong-token")],
        ["the read token", bearer(S.read)],
        ["the device password as a token", bearer(S.ingest)],
      ];
      for (const [name, auth] of cases) {
        const res = await worker(method, urlPath, { headers: auth ? { authorization: auth } : {}, body });
        eq(`${method} ${urlPath}, ${name}: 401`, [res.status, res.json?.error?.code], [401, "unauthorized"]);
      }
    }
    eq("refused calls changed nothing: no rules", (await admin("GET", "/v1/alerts/rules")).json, { rules: [] });
    eq("refused test notifications sent nothing", await pushedCount(), 0);
  });

  await section("ingest: body limits and garbage", async () => {
    await fresh();
    const base = packet({ ts: nowS() - 60 });
    const auth = { authorization: basic(S.ingest), "content-type": "application/json" };

    const big = await worker("POST", "/otlp/v1/metrics", { headers: auth, body: Buffer.alloc(70 * 1024, 0x20) });
    eq("body of 70 KiB: 413 payload_too_large", [big.status, big.json?.error?.code], [413, "payload_too_large"]);
    const bigStream = await worker("POST", "/otlp/v1/metrics", {
      headers: auth,
      chunks: [Buffer.alloc(40000, 0x20), Buffer.alloc(40000, 0x20)],
    });
    eq("70 KiB sent chunked, no Content-Length: 413", bigStream.status, 413);
    const over = await worker("POST", "/otlp/v1/metrics", { headers: auth, body: padded(base, 65537).body });
    eq("a valid packet of 64 KiB + 1 byte: 413", over.status, 413);
    eq("nothing stored after the 413s", await count("samples"), 0);

    const garbage = [
      ["text that is not JSON", "not json"],
      ["an empty body", ""],
      ["a truncated packet", base.body.slice(0, 200)],
      ["an empty JSON object", "{}"],
      ["a JSON array", "[]"],
      ["JSON of the wrong shape", '{"resourceMetrics": 5}'],
      ["a packet without any value", JSON.stringify({ resourceMetrics: [{ scopeMetrics: [{ metrics: [] }] }] })],
    ];
    for (const [name, body] of garbage) {
      const res = await worker("POST", "/otlp/v1/metrics", { headers: auth, body });
      eq(`${name}: 400 bad_request`, [res.status, res.json?.error?.code], [400, "bad_request"]);
    }
    const allNull = JSON.parse(base.body);
    for (const metric of allNull.resourceMetrics[0].scopeMetrics[0].metrics) metric.gauge.dataPoints[0].asDouble = null;
    const nulls = await worker("POST", "/otlp/v1/metrics", { headers: auth, body: JSON.stringify(allNull) });
    eq("a packet where every value is null: 400 bad_request", [nulls.status, nulls.json?.error?.code], [400, "bad_request"]);
    eq("nothing stored after the 400s", [await count("samples"), await count("devices")], [0, 0]);

    const exact = await worker("POST", "/otlp/v1/metrics", { headers: auth, body: padded(base, 65536).body });
    eq("a valid packet of exactly 64 KiB: 200", exact.status, 200);
    eq("the 64 KiB packet is stored", await count("samples"), 1);
  });

  await section("ingest and latest", async () => {
    await fresh();
    const none = await get("/v1/latest");
    eq("latest before any packet: 404 no_data", [none.status, none.json?.error?.code], [404, "no_data"]);

    const t = nowS() - 100;
    const first = packet({ ts: t });
    const res = await ingest(first);
    eq("full packet: 200 {}", [res.status, res.json], [200, {}]);
    const latest = await get("/v1/latest");
    eq("latest: 200", latest.status, 200);
    const body = latest.json ?? {};
    eq("latest: ts is the sample time of the packet", body.ts, t);
    eq("latest: all 17 values, as sent", body.values, first.values);
    eq("latest: 17 values", Object.keys(body.values ?? {}).length, 17);
    eq(
      "latest: device, location, firmware",
      [body.device?.id, body.device?.location, body.device?.firmware],
      ["test-device", "test_room", "1.0.0"],
    );
    eq("latest: device is online", body.device?.online, true);
    ok("latest: age_s is about 100 s", body.age_s >= 100 && body.age_s <= 110, `age_s ${body.age_s}`);
    eq("latest: no active alerts", body.alerts, []);

    const byKey = await get("/v1/latest?device=test-device");
    eq("latest?device=test-device: 200", [byKey.status, byKey.json?.ts], [200, t]);
    const unknown = await get("/v1/latest?device=no-such-device");
    eq("latest?device=<unknown>: 404 device_not_found", [unknown.status, unknown.json?.error?.code], [404, "device_not_found"]);
    const empty = await get("/v1/latest?device=");
    eq("latest?device= (empty): 400", empty.status, 400);

    const again = await ingest(first);
    eq("the same packet again: 200 {}", [again.status, again.json], [200, {}]);
    eq("the same packet again adds no row", await count("samples"), 1);

    const withExtra = packet({ ts: t + 10, extra: { room_co2_ppm: 612.5 } });
    eq("a packet with an unknown metric: 200", (await ingest(withExtra)).status, 200);
    const extraLatest = (await get("/v1/latest")).json ?? {};
    eq("latest shows the unknown metric", extraLatest.values?.room_co2_ppm, 612.5);
    eq("latest: 18 values now", Object.keys(extraLatest.values ?? {}).length, 18);
    const extraRow = await rows(`SELECT extra FROM samples WHERE ts = ${t + 10}`);
    eq("samples.extra holds the unknown metric", JSON.parse(extraRow[0]?.extra ?? "null"), { room_co2_ppm: 612.5 });

    const partial = packet({ ts: t + 20, drop: ["humidity_percent", "wifi_rssi"] });
    eq("a packet without two metrics: 200", (await ingest(partial)).status, 200);
    const partialLatest = (await get("/v1/latest")).json ?? {};
    eq("latest shows 15 values, none of the dropped ones", [
      Object.keys(partialLatest.values ?? {}).length,
      "humidity_percent" in (partialLatest.values ?? {}),
      "wifi_rssi" in (partialLatest.values ?? {}),
    ], [15, false, false]);

    // The parser's fixture with null values mixed in: its clock is far off, so the server time is used.
    const mixed = fs.readFileSync(path.join(backendDir, "crates/otlp/tests/fixtures/null_values_packet.json"));
    const mixedRes = await worker("POST", "/otlp/v1/metrics", { headers: { authorization: basic(S.ingest) }, body: mixed });
    eq("a packet with null values mixed in: 200", mixedRes.status, 200);
    const mixedLatest = (await get("/v1/latest")).json ?? {};
    eq("a packet without a device_id belongs to the device \"default\"", mixedLatest.device?.id, "default");
    eq("latest shows only the values that were real (known and unknown metrics)", Object.keys(mixedLatest.values ?? {}).sort(), ["co2_ppm", "pm2_5_mass"]);
    ok("a sample time far from the server clock is replaced by the server time", Math.abs((mixedLatest.ts ?? 0) - nowS()) <= 15, `ts ${mixedLatest.ts}`);

    const other = packet({ ts: t + 30, device: "second-device" });
    eq("a packet of a second device: 200", (await ingest(other)).status, 200);
    eq("latest without ?device= is the device seen last", (await get("/v1/latest")).json?.device?.id, "second-device");
    eq("latest?device= still finds the first one", (await get("/v1/latest?device=test-device")).json?.ts, t + 20);
  });

  await section("quiet packet writes exactly two rows", async () => {
    await fresh();
    await putRule(1, THRESHOLD_RULE);
    await putRule(2, { kind: "offline", hold_s: 300, title: "Датчик молчит", priority: "quiet" });
    const t = nowS() - 100;
    await ingest(packet({ ts: t, pm25: 2.3 }));
    // Count every INSERT, UPDATE and DELETE on the application tables.
    const tables = ["devices", "samples", "alert_rules", "alert_state", "alert_events"];
    const setup = ["CREATE TABLE e2e_changes (tbl TEXT, op TEXT)"];
    for (const table of tables) {
      for (const op of ["INSERT", "UPDATE", "DELETE"]) {
        setup.push(
          `CREATE TRIGGER e2e_${table}_${op} AFTER ${op} ON ${table} BEGIN INSERT INTO e2e_changes VALUES ('${table}', '${op}'); END`,
        );
      }
    }
    await sql(setup.join("; "));
    try {
      const res = await ingest(packet({ ts: t + 50, pm25: 2.3 }));
      eq("quiet packet with two rules defined: 200", res.status, 200);
      await settle(500);
      const changes = await rows("SELECT tbl, op, COUNT(*) AS n FROM e2e_changes GROUP BY tbl, op ORDER BY tbl, op");
      eq(
        "a quiet packet writes one sample row and one device row, nothing else",
        changes,
        [
          { tbl: "devices", op: "UPDATE", n: 1 },
          { tbl: "samples", op: "INSERT", n: 1 },
        ],
      );
    } finally {
      const teardown = ["DROP TABLE e2e_changes"];
      for (const table of tables) for (const op of ["INSERT", "UPDATE", "DELETE"]) teardown.unshift(`DROP TRIGGER e2e_${table}_${op}`);
      await sql(teardown.join("; "));
    }
  });

  await section("threshold rule: fires on crossing, clears below clear_at", async () => {
    await fresh();
    const created = await putRule(1, THRESHOLD_RULE);
    eq("rule created: 201", created.status, 201);
    const t = nowS() - 200;

    eq("quiet packet: 200", (await ingest(packet({ ts: t, pm25: 2.3 }))).status, 200);
    let view = await alertsView();
    eq("quiet packet: no events, nothing active", [view.events.length, view.active.length], [0, 0]);
    eq("quiet packet: no notification", await pushedCount(), 0);

    eq("packet above fire_at: 200", (await ingest(packet({ ts: t + 50, pm25: 48.2 }))).status, 200);
    let sent = await waitForPushes(1);
    eq("one notification after the crossing", sent.length, 1);
    eq("notification: title and loudness of the rule", [sent[0]?.title, sent[0]?.priority], ["PM2.5 высокий", 1]);
    ok("notification: message shows the value", /48,2/.test(sent[0]?.message ?? ""), `message ${show(sent[0]?.message)}`);
    eq("notification: carries the event time", sent[0]?.timestamp, t + 50);
    eq("notification: reached the configured URL with the configured keys", [sent[0]?.path, sent[0]?.keys], ["/1/messages.json", true]);

    view = await alertsView();
    eq("alert is active after firing", view.active.map((a) => [a.rule_id, a.title, a.state, a.value]), [[1, "PM2.5 высокий", "firing", 48.2]]);
    const latestWhileFiring = (await get("/v1/latest")).json;
    eq("latest lists the active alert", latestWhileFiring?.alerts?.map((a) => [a.rule_id, a.state]), [[1, "firing"]]);

    eq("packet between clear_at and fire_at: 200", (await ingest(packet({ ts: t + 100, pm25: 22 }))).status, 200);
    view = await alertsView();
    eq("between the thresholds: still active, no new event", [view.active.length, view.events.length], [1, 1]);

    eq("packet below clear_at: 200", (await ingest(packet({ ts: t + 150, pm25: 11.3 }))).status, 200);
    sent = await waitForPushes(2);
    eq("two notifications in total", sent.length, 2);
    eq("resolved notification: title with \"прошло\", always quiet", [sent[1]?.title, sent[1]?.priority], ["PM2.5 высокий: прошло", -1]);
    ok("resolved notification: message shows the value", /11,3/.test(sent[1]?.message ?? ""), `message ${show(sent[1]?.message)}`);

    view = await viewWhere((v) => v.events.length === 2 && v.events.every((e) => e.sent_at !== null));
    eq("nothing active after clearing", view.active, []);
    eq("exactly two events, newest first", view.events.map((e) => e.kind), ["resolved", "fired"]);
    eq("events: titles, loudness, values", view.events.map((e) => [e.title, e.priority, e.value]), [
      ["PM2.5 высокий: прошло", "quiet", 11.3],
      ["PM2.5 высокий", "high", 48.2],
    ]);
    eq("events: both accepted by Pushover on the first try", view.events.map((e) => [e.sent_at !== null, e.attempts, e.send_error]), [
      [true, 1, null],
      [true, 1, null],
    ]);
    eq("events: device and rule", view.events.map((e) => [e.device, e.rule_id]), [["test-device", 1], ["test-device", 1]]);
  });

  await section("threshold rule with hold_s: waits, then fires and clears", async () => {
    await fresh();
    await putRule(1, { ...THRESHOLD_RULE, hold_s: 100 });
    const t = nowS() - 300;
    const send = (offset, pm25) => ingest(packet({ ts: t + offset, pm25 }));
    const eventCount = async () => (await alertsView()).events.length;

    await send(0, 30);
    eq("bad value, hold not over (0 s): no event", await eventCount(), 0);
    await send(50, 30);
    eq("bad value, hold not over (50 s): no event", await eventCount(), 0);
    eq("pending is not an active alert", (await alertsView()).active, []);
    await send(100, 30);
    const fired = await waitForPushes(1);
    eq("hold over (100 s): one notification", fired.length, 1);
    eq("notification is the rule's title and loudness", [fired[0]?.title, fired[0]?.priority], ["PM2.5 высокий", 1]);
    ok("message says how long the value held", /держится/.test(fired[0]?.message ?? ""), `message ${show(fired[0]?.message)}`);

    await send(150, 10);
    let view = await alertsView();
    eq("normal value, clearing hold not over: still active (clearing), no new event", [view.active.map((a) => a.state), view.events.length], [["clearing"], 1]);
    await send(200, 10);
    eq("normal for 50 s: no new event", await eventCount(), 1);
    await send(250, 10);
    const resolved = await waitForPushes(2);
    eq("normal for the hold time: resolved notification", [resolved[1]?.title, resolved[1]?.priority], ["PM2.5 высокий: прошло", -1]);
    view = await alertsView();
    eq("two events, nothing active", [view.events.length, view.active.length], [2, 0]);
    await settle();
    eq("no further notification", await pushedCount(), 2);
  });

  await section("threshold rule with hold_s: a value that recovers in time produces nothing", async () => {
    await fresh();
    await putRule(1, { ...THRESHOLD_RULE, hold_s: 100 });
    const t = nowS() - 300;
    const send = (offset, pm25) => ingest(packet({ ts: t + offset, pm25 }));
    const eventCount = async () => (await alertsView()).events.length;

    await send(0, 30);
    await send(50, 10);
    await send(100, 10);
    eq("bad, then normal before the hold ends: no event", await eventCount(), 0);
    await send(150, 30);
    await send(200, 30);
    eq("bad again: the hold starts anew, 50 s in: no event", await eventCount(), 0);
    await settle();
    eq("no notification so far", await pushedCount(), 0);
    await send(250, 30);
    const sent = await waitForPushes(1);
    eq("100 s after the renewed start: it fires", [sent.length, await eventCount()], [1, 1]);
  });

  await section("threshold rule bound to one device", async () => {
    await fresh();
    const t = nowS() - 100;
    await ingest(packet({ ts: t, pm25: 2.3 }));
    const created = await putRule(1, { ...THRESHOLD_RULE, device: "test-device" });
    eq("rule bound to a known device: 201, device shown", [created.status, created.json?.device], [201, "test-device"]);
    await ingest(packet({ ts: t + 10, pm25: 60, device: "other-device" }));
    await settle();
    eq("another device above the threshold: no notification", await pushedCount(), 0);
    await ingest(packet({ ts: t + 20, pm25: 60 }));
    const sent = await waitForPushes(1);
    eq("the bound device above the threshold: one notification", sent.length, 1);
    eq("event names the device", (await alertsView()).events.map((e) => e.device), ["test-device"]);
  });

  await section("offline rule through the schedule", async () => {
    await fresh();
    await putRule(2, { kind: "offline", hold_s: 300, title: "Датчик молчит", priority: "quiet" });
    const t = nowS();
    await ingest(packet({ ts: t - 20, pm25: 2.3 }));

    eq("scheduled run while the sensor is alive: 200", (await cron()).status, 200);
    eq("alive sensor: no event", (await alertsView()).events.length, 0);

    await sql(`UPDATE devices SET last_seen = ${nowS() - 900}`);
    eq("latest: a silent device is not online", (await get("/v1/latest")).json?.device?.online, false);
    eq("scheduled run, silence past hold_s: 200", (await cron()).status, 200);
    const sent = await waitForPushes(1);
    eq("one notification", sent.length, 1);
    eq("notification: rule title, quiet", [sent[0]?.title, sent[0]?.priority], ["Датчик молчит", -1]);
    ok("message says when the last packet came", /Последний пакет/.test(sent[0]?.message ?? ""), `message ${show(sent[0]?.message)}`);
    let view = await alertsView();
    eq("alert is active", view.active.map((a) => [a.rule_id, a.state]), [[2, "firing"]]);

    eq("second scheduled run: 200", (await cron(12)).status, 200);
    await settle();
    eq("second run sends nothing again", [await pushedCount(), (await alertsView()).events.length], [1, 1]);

    eq("the next packet: 200", (await ingest(packet({ ts: t, pm25: 2.3 }))).status, 200);
    const back = await waitForPushes(2);
    eq("resolved notification, quiet", [back[1]?.title, back[1]?.priority], ["Датчик молчит: прошло", -1]);
    ok("message says the sensor is back", /Снова на связи/.test(back[1]?.message ?? ""), `message ${show(back[1]?.message)}`);
    view = await alertsView();
    eq("nothing active, two events", [view.active.length, view.events.map((e) => e.kind)], [0, ["resolved", "fired"]]);
    eq("latest: online again", (await get("/v1/latest")).json?.device?.online, true);
  });

  await section("missing rule through real ingest and the schedule", async () => {
    await fresh();
    await putRule(3, { kind: "missing", metric: "humidity_percent", hold_s: 150, title: "Нет влажности", priority: "normal" });
    const t = nowS() - 300;
    const without = (offset) => ingest(packet({ ts: t + offset, drop: ["humidity_percent"] }));

    await ingest(packet({ ts: t }));
    await without(50);
    await without(100);
    await without(150);
    eq("scheduled run, gap of exactly hold_s: 200", (await cron()).status, 200);
    eq("gap not longer than hold_s: no event", (await alertsView()).events.length, 0);

    await without(200);
    eq("scheduled run, gap longer than hold_s: 200", (await cron()).status, 200);
    const sent = await waitForPushes(1);
    eq("one notification", sent.length, 1);
    eq("notification: rule title, normal loudness", [sent[0]?.title, sent[0]?.priority], ["Нет влажности", 0]);
    ok("message names the metric", /humidity_percent/.test(sent[0]?.message ?? ""), `message ${show(sent[0]?.message)}`);
    eq("alert is active", (await alertsView()).active.map((a) => [a.rule_id, a.state]), [[3, "firing"]]);

    eq("second scheduled run: 200", (await cron(12)).status, 200);
    await settle();
    eq("second run sends nothing again", [await pushedCount(), (await alertsView()).events.length], [1, 1]);

    eq("packet with the metric: 200", (await ingest(packet({ ts: t + 250 }))).status, 200);
    eq("ingest does not resolve a missing rule: still one event", (await alertsView()).events.length, 1);
    eq("scheduled run after the metric is back: 200", (await cron(17)).status, 200);
    const back = await waitForPushes(2);
    eq("resolved notification, quiet", [back[1]?.title, back[1]?.priority], ["Нет влажности: прошло", -1]);
    ok("message names the metric", /humidity_percent/.test(back[1]?.message ?? ""), `message ${show(back[1]?.message)}`);
    const view = await alertsView();
    eq("nothing active, two events", [view.active.length, view.events.map((e) => e.kind)], [0, ["resolved", "fired"]]);
  });

  await section("missing rule: a silent device does not fire it", async () => {
    await fresh();
    await putRule(3, { kind: "missing", metric: "humidity_percent", hold_s: 150, title: "Нет влажности", priority: "normal" });
    const t = nowS() - 300;
    await ingest(packet({ ts: t }));
    for (const offset of [50, 100, 150, 200]) await ingest(packet({ ts: t + offset, drop: ["humidity_percent"] }));
    await sql(`UPDATE devices SET last_seen = ${nowS() - 900}`);
    eq("scheduled run for a silent device: 200", (await cron()).status, 200);
    await settle();
    eq("silent device: no event, no notification", [(await alertsView()).events.length, await pushedCount()], [0, 0]);
    eq("silent device: no alert state written", await count("alert_state"), 0);

    // The same data fires once the device is on line again: the rule was armed.
    await ingest(packet({ ts: t + 250, drop: ["humidity_percent"] }));
    eq("scheduled run for a device on line again: 200", (await cron(12)).status, 200);
    const sent = await waitForPushes(1);
    eq("the rule fires once the device is back", sent.map((s) => s.title), ["Нет влажности"]);
  });

  await section("rules API: create, replace, list, delete", async () => {
    await fresh();
    eq("no rules at the start", (await admin("GET", "/v1/alerts/rules")).json, { rules: [] });

    const created = await putRule(1, THRESHOLD_RULE);
    eq("create: 201", created.status, 201);
    const rule = created.json ?? {};
    eq(
      "create: the stored rule comes back",
      { ...rule, updated_at: typeof rule.updated_at },
      { id: 1, device: null, ...THRESHOLD_RULE, enabled: true, updated_at: "number" },
    );

    const replaced = await putRule(1, { ...THRESHOLD_RULE, title: "PM2.5 очень высокий", fire_at: 35, priority: "normal" });
    eq("replace: 200", replaced.status, 200);
    eq("replace: new title, threshold, loudness", [replaced.json?.title, replaced.json?.fire_at, replaced.json?.priority], ["PM2.5 очень высокий", 35, "normal"]);

    const minimal = await putRule(2, { kind: "offline", hold_s: 300, title: "Датчик молчит" });
    eq("create with optional fields left out: 201", minimal.status, 201);
    eq(
      "defaults: normal loudness, enabled, no device, no thresholds",
      [minimal.json?.priority, minimal.json?.enabled, minimal.json?.device, minimal.json?.metric, minimal.json?.fire_at],
      ["normal", true, null, null, null],
    );

    const list = (await admin("GET", "/v1/alerts/rules")).json?.rules ?? [];
    eq("list: both rules, by id", list.map((r) => [r.id, r.kind, r.title]), [
      [1, "threshold", "PM2.5 очень высокий"],
      [2, "offline", "Датчик молчит"],
    ]);

    const again = await putRule(1, list[0]);
    eq("a rule read with GET can be sent back as it is: 200", again.status, 200);

    const gone = await admin("DELETE", "/v1/alerts/rules/1");
    eq("delete: 204 with an empty body", [gone.status, gone.text], [204, ""]);
    const goneAgain = await admin("DELETE", "/v1/alerts/rules/1");
    eq("delete the same rule again: 404 rule_not_found", [goneAgain.status, goneAgain.json?.error?.code], [404, "rule_not_found"]);
    const unknown = await admin("DELETE", "/v1/alerts/rules/999");
    eq("delete an unknown rule: 404 rule_not_found", [unknown.status, unknown.json?.error?.code], [404, "rule_not_found"]);
    eq("list after delete: the other rule only", ((await admin("GET", "/v1/alerts/rules")).json?.rules ?? []).map((r) => r.id), [2]);

    for (const [method, urlPath] of [["PUT", "/v1/alerts/rules/abc"], ["PUT", "/v1/alerts/rules/0"], ["PUT", "/v1/alerts/rules/-1"], ["DELETE", "/v1/alerts/rules/abc"]]) {
      const res = await admin(method, urlPath, method === "PUT" ? THRESHOLD_RULE : undefined);
      eq(`${method} ${urlPath}: 400`, res.status, 400);
    }
    const big = await putRule(5, { ...THRESHOLD_RULE, title: "x".repeat(5000) });
    eq("rule body over 4 KiB: 413", big.status, 413);
  });

  await section("rules API: invalid bodies are refused and name the field", async () => {
    await fresh();
    await ingest(packet({ ts: nowS() - 60 }));
    const th = { kind: "threshold", metric: "pm2_5_mass", op: "gt", fire_at: 25, hold_s: 0, title: "x" };
    const off = { kind: "offline", hold_s: 300, title: "x" };
    const miss = { kind: "missing", metric: "pm2_5_mass", hold_s: 300, title: "x" };
    const without = (rule, field) => Object.fromEntries(Object.entries(rule).filter(([key]) => key !== field));
    const cases = [
      ["threshold without metric", without(th, "metric"), "metric"],
      ["threshold with an unknown metric", { ...th, metric: "nonsense" }, "metric"],
      ["threshold without op", without(th, "op"), "op"],
      ["threshold without fire_at", without(th, "fire_at"), "fire_at"],
      ["gt with clear_at above fire_at", { ...th, clear_at: 30 }, "clear_at"],
      ["lt with clear_at below fire_at", { ...th, op: "lt", clear_at: 10 }, "clear_at"],
      ["negative hold_s", { ...th, hold_s: -1 }, "hold_s"],
      ["hold_s above a week", { ...th, hold_s: 700000 }, "hold_s"],
      ["offline with hold_s below 150", { ...off, hold_s: 100 }, "hold_s"],
      ["missing with hold_s below 150", { ...miss, hold_s: 100 }, "hold_s"],
      ["offline with a metric", { ...off, metric: "pm2_5_mass" }, "metric"],
      ["offline with fire_at", { ...off, fire_at: 25 }, "fire_at"],
      ["offline with op", { ...off, op: "gt" }, "op"],
      ["missing without metric", without(miss, "metric"), "metric"],
      ["missing with clear_at", { ...miss, clear_at: 1 }, "clear_at"],
      ["blank title", { ...th, title: "   " }, "title"],
      ["title with a line break", { ...th, title: "a\nb" }, "title"],
      ["title longer than the limit", { ...th, title: "я".repeat(300) }, "title"],
      ["empty device", { ...th, device: "" }, "device"],
      ["unknown device", { ...th, device: "no-such-device" }, "device"],
      ["missing title", without(th, "title"), "title"],
      ["missing hold_s", without(th, "hold_s"), "hold_s"],
      ["missing kind", without(th, "kind"), "kind"],
      ["missing with hold_s above an hour", { ...miss, hold_s: 3601 }, "hold_s"],
      // A wrong type or an unknown enum value is refused by the JSON decoder
      // (bad_request): its message quotes the value, not the field.
      ["unknown kind", { ...th, kind: "bogus" }, "bogus"],
      ["unknown op", { ...th, op: "ge" }, "ge"],
      ["unknown priority", { ...th, priority: "loud" }, "loud"],
      ["hold_s as text", { ...th, hold_s: "abc" }, "abc"],
      ["fire_at as text", { ...th, fire_at: "high" }, "high"],
      ["enabled as text", { ...th, enabled: "yes" }, "yes"],
      ["an unknown field", { ...th, colour: "red" }, "colour"],
      ["id in the body differs from the path", { ...th, id: 7 }, "id"],
    ];
    for (const [name, body, field, known] of cases) {
      const res = await putRule(1, body);
      const message = res.json?.error?.message ?? res.text;
      report(
        `invalid rule (${name}): 400, message names "${field}"`,
        res.status === 400 && message.includes(field),
        `got ${res.status} ${show(message)}`,
        known,
      );
    }
    for (const [name, body] of [["text that is not JSON", "not json"], ["a JSON array", "[]"], ["a JSON string", '"rule"']]) {
      const res = await worker("PUT", "/v1/alerts/rules/1", { headers: { authorization: bearer(S.admin), "content-type": "application/json" }, body });
      eq(`invalid rule (${name}): 400 bad_request`, [res.status, res.json?.error?.code], [400, "bad_request"]);
    }
    eq("no invalid body created a rule", (await admin("GET", "/v1/alerts/rules")).json, { rules: [] });
    eq("missing rule with hold_s of one hour: 201", (await putRule(1, { ...miss, hold_s: 3600 })).status, 201);
    eq("offline rule with hold_s of one week: 201", (await putRule(2, { ...off, hold_s: 604800 })).status, 201);
  });

  await section("rule disabled while firing", async () => {
    await fresh();
    await putRule(1, THRESHOLD_RULE);
    const t = nowS() - 200;
    await ingest(packet({ ts: t, pm25: 48 }));
    await waitForPushes(1);
    eq("the rule fired", (await alertsView()).active.length, 1);

    const off = await putRule(1, { ...THRESHOLD_RULE, enabled: false });
    eq("disable: 200", off.status, 200);
    const view = await alertsView();
    eq("disabled: not listed as active, no new event", [view.active.length, view.events.length], [0, 1]);
    eq("disabled: its alert state is gone", await count("alert_state"), 0);
    await settle();
    eq("disabling sent no notification", await pushedCount(), 1);

    eq("packet above the threshold after disabling: 200", (await ingest(packet({ ts: t + 50, pm25: 60 }))).status, 200);
    eq("scheduled run after disabling: 200", (await cron()).status, 200);
    await settle();
    eq("no further notification", await pushedCount(), 1);
    const after = await alertsView();
    eq("still not active, still one event", [after.active.length, after.events.length], [0, 1]);
    eq("latest lists no alert", (await get("/v1/latest")).json?.alerts, []);

    await putRule(1, THRESHOLD_RULE);
    await ingest(packet({ ts: t + 100, pm25: 61 }));
    const again = await waitForPushes(2);
    eq("enabled again: a new incident fires from a clean state", [again.length, (await alertsView()).active.length], [2, 1]);
  });

  await section("rule deleted while firing", async () => {
    await fresh();
    await putRule(1, THRESHOLD_RULE);
    const t = nowS() - 200;
    await ingest(packet({ ts: t, pm25: 48 }));
    await waitForPushes(1);
    eq("the rule fired", (await alertsView()).active.length, 1);

    eq("delete: 204", (await admin("DELETE", "/v1/alerts/rules/1")).status, 204);
    const view = await alertsView();
    eq("deleted: not active, the event stays in the journal", [view.active.length, view.events.length, view.events[0]?.kind], [0, 1, "fired"]);
    eq("deleted: its alert state is gone", await count("alert_state"), 0);

    eq("packet above the threshold: 200", (await ingest(packet({ ts: t + 50, pm25: 60 }))).status, 200);
    eq("packet back to normal: 200", (await ingest(packet({ ts: t + 100, pm25: 5 }))).status, 200);
    eq("scheduled run: 200", (await cron()).status, 200);
    await settle();
    eq("no further notification", await pushedCount(), 1);
    eq("alerts and latest still answer", [(await get("/v1/alerts")).status, (await get("/v1/latest")).status, (await get("/v1/latest")).json?.alerts], [200, 200, []]);
  });

  await section("offline rule deleted while firing", async () => {
    await fresh();
    await putRule(2, { kind: "offline", hold_s: 300, title: "Датчик молчит", priority: "quiet" });
    await ingest(packet({ ts: nowS() - 20 }));
    await sql(`UPDATE devices SET last_seen = ${nowS() - 900}`);
    await cron();
    await waitForPushes(1);
    eq("the offline rule fired", (await alertsView()).active.length, 1);

    eq("delete: 204", (await admin("DELETE", "/v1/alerts/rules/2")).status, 204);
    eq("scheduled run after the delete: 200", (await cron(12)).status, 200);
    eq("packet after the delete: 200", (await ingest(packet({ ts: nowS() }))).status, 200);
    await settle();
    const view = await alertsView();
    eq("no resolved event, no further notification", [view.active.length, view.events.length, await pushedCount()], [0, 1, 1]);
  });

  await section("Pushover failing: 500 slow, ingest answer is not delayed; retry by schedule", async () => {
    await fresh();
    await putRule(1, THRESHOLD_RULE);
    await pushoverStub.mode({ status: 500, delay_ms: 3000 });
    const t = nowS() - 5;
    const res = await ingest(packet({ ts: t, pm25: 48 }));
    eq("ingest during a slow Pushover 500: 200 {}", [res.status, res.json], [200, {}]);
    ok(`the answer did not wait for Pushover (${Math.round(res.ms)} ms, stub delays 3000 ms)`, res.ms < 1500, `${Math.round(res.ms)} ms`);
    await waitFor(async () => (await pushedCount()) >= 1);
    eq("Pushover was asked once", await pushedCount(), 1);
    const failed1 = await waitFor(async () => {
      const event = (await alertsView()).events[0];
      return event && event.attempts === 1 ? event : null;
    }, { timeout: 10000 });
    eq("event stays unsent after the 500: attempts 1, no error recorded", [failed1?.sent_at, failed1?.attempts, failed1?.send_error], [null, 1, null]);
    eq("the stored sample is there", (await get("/v1/latest")).json?.ts, t);

    await pushoverStub.mode({ status: 500 });
    eq("scheduled run, event younger than 120 s: 200", (await cron()).status, 200);
    eq("a young event is not retried by the schedule", [await pushedCount(), (await alertsView()).events[0]?.attempts], [1, 1]);

    await sql("UPDATE alert_events SET ts = ts - 300 WHERE sent_at IS NULL");
    // Wait for ingest's 3000 ms slow Pushover attempt to finish and release its
    // in-flight `claimed_at` lease before triggering the scheduled retry.
    await waitFor(async () => (await count("alert_events", "claimed_at IS NOT NULL")) === 0, { timeout: 8000 });
    eq("scheduled run, aged event, Pushover still failing: 200", (await cron(12)).status, 200);
    const second = (await alertsView()).events[0];
    eq("retry counted: two requests, attempts 2, still unsent", [await pushedCount(), second?.attempts, second?.sent_at, second?.send_error], [2, 2, null, null]);

    await pushoverStub.mode({ status: 200 });
    eq("scheduled run, Pushover works again: 200", (await cron(17)).status, 200);
    const third = (await alertsView()).events[0];
    eq("delivered by the schedule: attempts 3, sent", [await pushedCount(), third?.attempts, third?.sent_at !== null, third?.send_error], [3, 3, true, null]);
    eq("the retry carries the original title", (await pushed())[2]?.title, "PM2.5 высокий");
    eq("scheduled run once more: 200", (await cron(22)).status, 200);
    await settle();
    eq("an accepted event is never sent again", [await pushedCount(), (await alertsView()).events[0]?.attempts], [3, 3]);
  });

  await section("Pushover failing: dropped connection", async () => {
    await fresh();
    await putRule(1, THRESHOLD_RULE);
    await pushoverStub.mode({ drop: true, delay_ms: 3000 });
    const t = nowS() - 5;
    const res = await ingest(packet({ ts: t, pm25: 48 }));
    eq("ingest while Pushover drops the connection: 200 {}", [res.status, res.json], [200, {}]);
    ok(`the answer did not wait for Pushover (${Math.round(res.ms)} ms, stub holds 3000 ms, then drops)`, res.ms < 1500, `${Math.round(res.ms)} ms`);
    const event = await waitFor(async () => {
      const e = (await alertsView()).events[0];
      return e && e.attempts === 1 ? e : null;
    }, { timeout: 10000 });
    eq("event stays unsent: attempts 1, no error recorded", [event?.sent_at, event?.attempts, event?.send_error], [null, 1, null]);
    eq("the stored sample is there", (await get("/v1/latest")).json?.ts, t);

    await pushoverStub.mode({});
    await sql("UPDATE alert_events SET ts = ts - 300 WHERE sent_at IS NULL");
    await waitFor(async () => (await count("alert_events", "claimed_at IS NOT NULL")) === 0, { timeout: 8000 });
    eq("scheduled run, Pushover works: 200", (await cron()).status, 200);
    const retried = (await alertsView()).events[0];
    eq("delivered by the schedule: attempts 2, sent", [retried?.attempts, retried?.sent_at !== null, retried?.send_error], [2, true, null]);
  });

  await section("Pushover refusing (400): shown as send_error, never sent again", async () => {
    await fresh();
    await putRule(1, THRESHOLD_RULE);
    await pushoverStub.mode({ status: 400, errors: ["user identifier is invalid"] });
    const t = nowS() - 5;
    const res = await ingest(packet({ ts: t, pm25: 48 }));
    eq("ingest while Pushover answers 400: 200 {}", [res.status, res.json], [200, {}]);
    const refused = await waitFor(async () => {
      const e = (await alertsView()).events[0];
      return e && e.send_error ? e : null;
    }, { timeout: 8000 });
    ok("GET /v1/alerts shows Pushover's reason in send_error", /user identifier is invalid/.test(refused?.send_error ?? ""), `send_error ${show(refused?.send_error)}`);
    eq("refused event: no sent_at, attempts 1", [refused?.sent_at, refused?.attempts], [null, 1]);
    const refusedError = refused?.send_error;

    await pushoverStub.mode({});
    await sql("UPDATE alert_events SET ts = ts - 300 WHERE send_error IS NOT NULL");
    eq("scheduled run: 200", (await cron()).status, 200);
    eq("scheduled run again: 200", (await cron(12)).status, 200);
    await settle();
    const after = (await alertsView()).events[0];
    eq("a refused event is not sent again, nothing in the row changes", [await pushedCount(), after?.attempts, after?.sent_at, after?.send_error], [1, 1, null, refusedError]);

    eq("the next event is sent normally", (await ingest(packet({ ts: t + 10, pm25: 5 }))).status, 200);
    const sent = await waitForPushes(2);
    eq("resolved notification went out", sent[1]?.title, "PM2.5 высокий: прошло");
    const view = await viewWhere((v) => v.events[0]?.sent_at !== null && v.events[0]?.sent_at !== undefined);
    eq("events: resolved accepted, fired refused", view.events.map((e) => [e.kind, e.sent_at !== null, e.send_error !== null]), [
      ["resolved", true, false],
      ["fired", false, true],
    ]);
  });

  await section("test notification", async () => {
    await fresh();
    const res = await admin("POST", "/v1/alerts/test");
    eq("test notification: 200, accepted", [res.status, res.json], [200, { accepted: true, status: 200, error: null }]);
    const sent = await pushed();
    eq("Pushover received one message with the test title, normal loudness", [sent.length, sent[0]?.title, sent[0]?.priority, sent[0]?.keys], [1, "Проверка уведомлений", 0, true]);
    eq("no event row for a test", (await alertsView()).events, []);

    await pushoverStub.mode({ status: 400, errors: ["application token is invalid"] });
    const refused = await admin("POST", "/v1/alerts/test");
    eq("Pushover answers 400: HTTP status is still 200", refused.status, 200);
    eq("body says not accepted, with Pushover's status and reason", [refused.json?.accepted, refused.json?.status, refused.json?.error], [false, 400, "application token is invalid"]);

    await pushoverStub.mode({ status: 500 });
    const failedRes = await admin("POST", "/v1/alerts/test");
    eq("Pushover answers 500: HTTP 200, not accepted, status 500", [failedRes.status, failedRes.json?.accepted, failedRes.json?.status], [200, false, 500]);
    ok("Pushover answers 500: a reason is given", typeof failedRes.json?.error === "string" && failedRes.json.error.length > 0, show(failedRes.json));

    await pushoverStub.mode({ drop: true });
    const dropped = await admin("POST", "/v1/alerts/test");
    eq("connection dropped: HTTP 200, not accepted, no status", [dropped.status, dropped.json?.accepted, dropped.json?.status], [200, false, null]);
    ok("connection dropped: a reason is given", typeof dropped.json?.error === "string" && dropped.json.error.length > 0, show(dropped.json));
    eq("no event rows after the tests", (await alertsView()).events, []);
  });

  await section("cleanup: 30 days, only on the first run of an hour", async () => {
    await fresh();
    await ingest(packet({ ts: nowS() - 20 }));
    const day = 86400;
    const oldTs = nowS() - 31 * day;
    const newerTs = nowS() - 29 * day;
    const seed = () =>
      sql(
        `INSERT OR REPLACE INTO samples (device_id, ts, pm2_5_mass) VALUES (1, ${oldTs}, 1), (1, ${newerTs}, 2); ` +
          "DELETE FROM alert_events; " +
          `INSERT INTO alert_events (rule_id, device_id, ts, kind, value, title, message, priority, sent_at, attempts) VALUES ` +
          `(1, 1, ${oldTs}, 'fired', 1, 'old', 'old', 'normal', ${oldTs}, 1), ` +
          `(1, 1, ${newerTs}, 'fired', 2, 'newer', 'newer', 'normal', ${newerTs}, 1)`,
      );
    const left = async () => ({
      samples: (await rows("SELECT ts FROM samples ORDER BY ts")).length,
      events: (await rows("SELECT title FROM alert_events ORDER BY ts")).map((r) => r.title),
    });
    await seed();
    eq("seed: three samples (one live, one 31 days old, one 29 days old) and two events", await left(), { samples: 3, events: ["old", "newer"] });

    let mark = workerLog().length;
    eq("scheduled run at minute 7: 200", (await cron(7)).status, 200);
    eq("minute 7: nothing deleted", await left(), { samples: 3, events: ["old", "newer"] });
    ok("minute 7: the run's log line says cleanup is not due", await logMatches(mark, /cleanup not this run/), cronLines(mark));

    eq("scheduled run at minute 5:00: 200", (await cron(5, 0)).status, 200);
    eq("minute 5:00 is outside the first 5 minutes: nothing deleted", await left(), { samples: 3, events: ["old", "newer"] });

    mark = workerLog().length;
    eq("scheduled run at minute 0: 200", (await cron(0)).status, 200);
    eq("top of the hour: the old sample and the old event are gone, newer rows stay", await left(), { samples: 2, events: ["newer"] });
    ok("top of the hour: the log line reports one sample and one event deleted", await logMatches(mark, /cleanup deleted 1 samples.*1 events/), cronLines(mark));

    await seed();
    eq("scheduled run at minute 4:59: 200", (await cron(4, 59)).status, 200);
    eq("minute 4:59 is still in the first 5 minutes: cleanup runs", await left(), { samples: 2, events: ["newer"] });
  });

  await section("the Grafana stub saw nothing while no Grafana setting was set", async () => {
    const requests = await grafanaStub.requests();
    eq("no packet was forwarded in this run", requests.length, 0);
    ok("with none of the three set, the Worker stays silent about forwarding", !/grafana forward/.test(workerLog()));
  });
}

// ---------------------------------------------------------------------------
// Sections: forwarding
// ---------------------------------------------------------------------------

async function forwardingPhase({ section }) {
  const expectedAuth = basic(S.grafanaPassword, S.grafanaUser);
  await section("forwarding: a newly stored packet reaches Grafana as it was sent", async () => {
    await fresh(true);
    const t = nowS() - 100;
    const first = packet({ ts: t });
    eq("ingest: 200 {}", (await ingest(first)).status, 200);
    const seen = await waitFor(async () => (await grafanaStub.requests()).length >= 1);
    ok("the packet arrived at the Grafana stub", seen);
    const [req] = await grafanaStub.requests();
    eq("method, path, content type", [req?.method, req?.path, req?.content_type], ["POST", "/otlp/v1/metrics", "application/json"]);
    eq("body is byte for byte the same", [req?.sha256, req?.length], [createHash("sha256").update(first.body).digest("hex"), Buffer.byteLength(first.body)]);
    eq("Authorization is Basic with the configured user and password", req?.authorization === expectedAuth, true);

    eq("the same packet again: 200", (await ingest(first)).status, 200);
    await settle(1200);
    eq("a repeated packet is not forwarded again", (await grafanaStub.requests()).length, 1);

    const second = packet({ ts: t + 50 });
    await ingest(second);
    await waitFor(async () => (await grafanaStub.requests()).length >= 2);
    const all = await grafanaStub.requests();
    eq("a new packet is forwarded", [all.length, all[1]?.sha256], [2, createHash("sha256").update(second.body).digest("hex")]);

    await ingest(packet({ ts: t + 60 }), basic("wrong-password"));
    await worker("POST", "/otlp/v1/metrics", { headers: { authorization: basic(S.ingest) }, body: "not json" });
    await worker("POST", "/otlp/v1/metrics", { headers: { authorization: basic(S.ingest) }, body: Buffer.alloc(70 * 1024, 0x20) });
    await settle(1200);
    eq("refused packets (401, 400, 413) are not forwarded", (await grafanaStub.requests()).length, 2);
  });

  await section("forwarding: a failing Grafana does not affect the sensor", async () => {
    await fresh(true);
    const t = nowS() - 100;
    const cases = [
      ["answers 500", { status: 500 }],
      ["answers 400", { status: 400 }],
      ["answers 500 after 3 s", { status: 500, delay_ms: 3000 }],
      ["drops the connection", { drop: true }],
    ];
    let offset = 0;
    for (const [name, mode] of cases) {
      await grafanaStub.mode(mode);
      offset += 10;
      const pkt = packet({ ts: t + offset });
      const res = await ingest(pkt);
      eq(`Grafana ${name}: ingest answers 200 {}`, [res.status, res.json], [200, {}]);
      ok(`Grafana ${name}: the answer was quick (${Math.round(res.ms)} ms)`, res.ms < 1500, `${Math.round(res.ms)} ms`);
      eq(`Grafana ${name}: the sample is stored`, (await get("/v1/latest")).json?.ts, t + offset);
      await waitFor(async () => (await grafanaStub.requests()).length >= offset / 10);
    }
    eq("every packet was offered to Grafana once", (await grafanaStub.requests()).length, cases.length);
    await grafanaStub.mode({});
    await ingest(packet({ ts: t + 100 }));
    await waitFor(async () => (await grafanaStub.requests()).length >= cases.length + 1);
    eq("forwarding goes on after Grafana recovers", (await grafanaStub.requests()).length, cases.length + 1);

    // Pushover is independent of Grafana.
    await putRule(1, THRESHOLD_RULE);
    await grafanaStub.mode({ status: 500 });
    await ingest(packet({ ts: t + 110, pm25: 48 }));
    const sent = await waitForPushes(1);
    eq("an alert is still delivered while Grafana fails", sent.map((s) => s.title), ["PM2.5 высокий"]);
  });
}

function forwardingMissingPhase(missing) {
  return async ({ section }) => {
    await section(`forwarding: nothing is forwarded without ${missing}`, async () => {
      await fresh(true);
      const t = nowS() - 100;
      const res = await ingest(packet({ ts: t }));
      eq("ingest: 200 {}", [res.status, res.json], [200, {}]);
      eq("the sample is stored", (await get("/v1/latest")).json?.ts, t);
      await settle(1500);
      eq("nothing reached Grafana", (await grafanaStub.requests()).length, 0);
      ok("the Worker log says forwarding is off because a setting is missing", /grafana forward: off/.test(workerLog()));
    });
  };
}

// ---------------------------------------------------------------------------
// Main
// ---------------------------------------------------------------------------

async function startStub(name, script, port, extraArgs = []) {
  const proc = new Proc(`${name} stub`, [path.join(backendDir, "tools", script), "--port", String(port), ...extraArgs], path.join(tmpDir, `${name}-stub.log`));
  const ready = await waitFor(
    async () => {
      if (proc.exited) throw new Error(`${name} stub exited early:\n${proc.log().slice(-600)}`);
      try {
        return (await request(port, "GET", "/__stub/mode")).status === 200;
      } catch {
        return false;
      }
    },
    { timeout: 10000, interval: 100 },
  );
  if (!ready) throw new Error(`${name} stub did not start`);
  return proc;
}

async function main() {
  if (!process.env.AQM_DEV_SHELL) {
    console.error("Run this inside the dev shell:  sh tools/dev-shell.sh node tools/e2e.mjs");
    return 2;
  }
  if (!fs.existsSync(BUILD)) {
    console.error("The Worker is not built. Run first:  sh tools/dev-shell.sh npm run build");
    return 2;
  }
  const ports = [["worker (--port)", PORT.worker], ["Pushover stub (--pushover-port)", PORT.pushover], ["Grafana stub (--grafana-port)", PORT.grafana], ["inspector (--inspector-port)", PORT.inspector]];
  if (ports.some(([, p]) => !Number.isInteger(p) || p < 1 || p > 65535) || new Set(ports.map(([, p]) => p)).size !== ports.length) {
    console.error("Ports must be four different numbers between 1 and 65535.");
    return 2;
  }
  let busy = false;
  for (const [name, port] of ports) {
    if (await portBusy(port)) {
      console.error(`Port ${port} (${name}) is busy. Pick another with the option or its E2E_* variable, see the header of tools/e2e.mjs.`);
      busy = true;
    }
  }
  if (busy) return 2;

  tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "aqm-e2e-"));
  stateDir = path.join(tmpDir, "state");
  console.log(`temporary folder: ${tmpDir}${opts.keep ? " (kept)" : ""}`);
  const started = Date.now();

  try {
    console.log("== setup");
    await runToEnd([WRANGLER, "d1", "migrations", "apply", "DB", "--local", "--persist-to", stateDir]);
    console.log("-- migrations applied to the temporary database");
    await startStub("pushover", "pushover-stub.mjs", PORT.pushover);
    await startStub("grafana", "grafana-stub.mjs", PORT.grafana);
    console.log(`-- stubs up: Pushover on ${PORT.pushover}, Grafana on ${PORT.grafana}`);

    await phase("main", {}, mainPhase);
    const grafana = {
      endpoint: `http://127.0.0.1:${PORT.grafana}/otlp/v1/metrics`,
      username: S.grafanaUser,
      password: S.grafanaPassword,
    };
    await phase("forward", grafana, forwardingPhase);
    for (const [missing, key] of [["GRAFANA_ENDPOINT", "endpoint"], ["GRAFANA_USERNAME", "username"], ["GRAFANA_PASSWORD", "password"]]) {
      await phase(`without-${key}`, { ...grafana, [key]: "" }, forwardingMissingPhase(missing));
    }
  } finally {
    console.log("== teardown");
    for (const proc of [...running]) await proc.stop();
    const left = [];
    for (const [name, port] of ports) if (await portAnswers(port)) left.push(`${port} (${name})`);
    ok("every server started by the suite is stopped, no port left listening", left.length === 0, `still listening: ${left.join(", ")}`);
    if (!opts.keep) fs.rmSync(tmpDir, { recursive: true, force: true });
  }

  const seconds = Math.round((Date.now() - started) / 1000);
  console.log(`\n${passed + failed} checks: ${passed} passed, ${failed} failed${knownDiffs ? ` (${knownDiffs} of them known differences)` : ""}; ${seconds} s`);
  return failed === 0 ? 0 : 1;
}

let interrupted = false;
for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) {
  process.on(signal, () => {
    if (interrupted) return;
    interrupted = true;
    console.error(`\n${signal}: stopping what the suite started`);
    killAllNow();
    if (tmpDir && !opts.keep) fs.rmSync(tmpDir, { recursive: true, force: true });
    process.exit(130);
  });
}

main().then(
  (code) => process.exit(code),
  (err) => {
    console.error(`suite aborted: ${err.stack ?? err}`);
    process.exit(1);
  },
);
