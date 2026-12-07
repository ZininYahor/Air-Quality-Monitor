#!/usr/bin/env node
// Cold-start proxy for the built Worker: what a fresh isolate pays before and
// during its first request, measured in a fresh Node.js process per run.
// No dependencies.
//
//   sh tools/dev-shell.sh node tools/bench-startup.mjs [options]   (or: npm run bench:startup)
//
// Assumes the Worker is built (`sh tools/dev-shell.sh npm run build`).
//
// Each run is a new `node` process that, like workerd loading the Worker:
//   1. compile    `new WebAssembly.Module(index_bg.wasm)` (workerd does this for
//                 the `import source` of the wasm file);
//   2. evaluate   imports crates/worker/build/index.js, whose top level
//                 instantiates the module and runs the wasm-bindgen start code;
//   3. first      constructs the entrypoint and answers the first request;
//   4. second, tenth: the same request again (2nd and 10th call);
//   5. calls 11-40 and 241-290, each averaged per call: a young isolate
//      (code mostly in V8's baseline tier) and a steady one.
// One more process per scenario counts JS/wasm boundary crossings (calls of
// wasm imports and exports) of the 1st and 2nd call; it is not timed. With
// --profile-first, one more process per scenario profiles its first call.
// Each phase is timed as wall clock (performance.now) and as process CPU
// (process.cpuUsage, user + system, all threads, so V8's background compile
// threads count too).
//
// Scenarios (one request kind per run):
//   healthz  GET /healthz, touches nothing
//   unauth   POST /otlp/v1/metrics without credentials: 401
//   ingest   POST /otlp/v1/metrics, a full packet with valid Basic auth; D1 is a
//            JS fake with canned rows (4 rules, no states), no notification
//   latest   GET /v1/latest with a valid Bearer token; D1 fake as above
//   scheduled  the */5 cron run as deployed today: no offline/missing rules,
//            1 device, no retries, not the hourly cleanup (2 D1 queries)
//   ingest-then-scheduled, scheduled-then-ingest: the first call of one kind,
//            then the other (the 2nd call is the other path's first run)
//
// How close this is to Cloudflare: same engine family (V8; compare the V8
// version printed here with workerd's), same JS shim and wasm, same lazy wasm
// compilation default. Not the same: workerd's isolate setup, its V8 flags
// and code caching, the real Request/Response/D1 bindings, and the machine.
// Use it to compare builds with each other, not as Cloudflare CPU time.
//
// Options:
//   --runs 25             runs per scenario
//   --scenarios a,b       subset of the scenarios above (default: all)
//   --json <path>         write all samples and the summary
//   --node-flags "<f>"    extra flags for the child processes (e.g. "--no-wasm-lazy-compilation")
//   --profile-first       also show a CPU profile of each scenario's first call
//   --tmp-dir <dir>       where the rewritten entry module goes (default: the OS temp folder)
//   --wasm <path> --js <path>   another build (default: crates/worker/build/)

import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

const backendDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SELF = fileURLToPath(import.meta.url);
// A scenario is one call kind, or "<first>-then-<rest>": the first call of one
// kind, every later call of another (an isolate started by one, then used by
// the other).
const KINDS = ["healthz", "unauth", "ingest", "latest", "scheduled"];
const SCENARIOS = [...KINDS, "ingest-then-scheduled", "scheduled-then-ingest"];
const kindsOf = (scenario) => {
  const [first, rest = first] = scenario.split("-then-");
  return { first, rest };
};
const PHASES = ["compile", "evaluate", "first", "second", "tenth", "calls_11_40", "steady"];

const { values: opts } = parseArgs({
  options: {
    runs: { type: "string", default: "25" },
    scenarios: { type: "string", default: SCENARIOS.join(",") },
    json: { type: "string" },
    "node-flags": { type: "string", default: "" },
    "tmp-dir": { type: "string" },
    wasm: { type: "string", default: path.join(backendDir, "crates", "worker", "build", "index_bg.wasm") },
    js: { type: "string", default: path.join(backendDir, "crates", "worker", "build", "index.js") },
    // internal: one measurement in this process
    child: { type: "boolean", default: false },
    count: { type: "boolean", default: false },
    "profile-first": { type: "boolean", default: false },
    scenario: { type: "string" },
    entry: { type: "string" },
  },
});

// ---------------------------------------------------------------------------
// Child: one cold start
// ---------------------------------------------------------------------------

const SECRET = "bench-startup-secret-not-real-0123";
const NOW_S = Math.floor(Date.now() / 1000);

function fixturePacket() {
  const file = path.join(backendDir, "crates", "otlp", "tests", "fixtures", "full_packet.json");
  return fs.readFileSync(file, "utf8").replaceAll("1796126400000000000", `${NOW_S}000000000`);
}

const RULE_ROWS = [
  { id: 1, device_id: null, kind: "threshold", metric: "pm2_5_mass", op: "gt", fire_at: 25, clear_at: null, hold_s: 0, title: "PM2.5 высокий", priority: "high", enabled: 1, updated_at: 1 },
  { id: 2, device_id: null, kind: "threshold", metric: "pm10_mass", op: "gt", fire_at: 50, clear_at: null, hold_s: 300, title: "PM10 высокий", priority: "high", enabled: 1, updated_at: 1 },
  { id: 3, device_id: null, kind: "threshold", metric: "temperature_celsius", op: "lt", fire_at: 16, clear_at: null, hold_s: 600, title: "Холодно", priority: "normal", enabled: 1, updated_at: 1 },
  { id: 4, device_id: null, kind: "offline", metric: null, op: null, fire_at: null, clear_at: null, hold_s: 600, title: "Датчик молчит", priority: "normal", enabled: 1, updated_at: 1 },
];

const SAMPLE_ROW = {
  ts: NOW_S - 20, temperature_celsius: 23.45, humidity_percent: 41.2, pm1_0_mass: 1.23, pm2_5_mass: 2.34,
  pm4_0_mass: 3.45, pm10_mass: 4.56, pm0_5_count: 10.1, pm1_0_count: 12.2, pm2_5_count: 13.3, pm4_0_count: 13.4,
  pm10_count: 13.5, typical_particle_size: 0.62, sps30_fan_cleaning_age: 12.5, sps30_device_status: 0,
  case_fan_speed: 1450, wifi_rssi: -61, heap_free: 182344, extra: null,
};

// A stand-in for the D1 binding: canned rows by SQL text, D1's result shape.
function fakeD1() {
  const meta = (rowsRead, changes = 0) => ({
    served_by: "bench", duration: 0.1, changes, last_row_id: 0, changed_db: changes > 0,
    size_after: 0, rows_read: rowsRead, rows_written: changes,
  });
  const answer = (sql) => {
    let results = [];
    let changes = 0;
    if (sql.startsWith("SELECT id, last_ts FROM devices")) results = [{ id: 1, last_ts: NOW_S - 70 }];
    else if (sql.startsWith("SELECT id, first_seen, last_seen, last_ts FROM devices")) results = [{ id: 1, first_seen: NOW_S - 86400, last_seen: NOW_S - 20, last_ts: NOW_S - 20 }];
    else if (sql.includes("FROM alert_rules") && sql.includes("'threshold', 'offline'")) results = RULE_ROWS;
    else if (sql.startsWith("SELECT device_key, location, firmware, last_seen")) {
      results = [{ device_key: "test-device", location: "test_room", firmware: "1.0.0", last_seen: NOW_S - 20 }];
    } else if (sql.startsWith("SELECT ts,")) results = [SAMPLE_ROW];
    else if (sql.startsWith("INSERT INTO samples") || sql.startsWith("UPDATE devices")) changes = 1;
    return { success: true, results, meta: meta(results.length, changes) };
  };
  class D1PreparedStatement {
    constructor(sql, params = []) {
      this.sql = sql;
      this.params = params;
    }
    bind(...params) {
      return new D1PreparedStatement(this.sql, params);
    }
    async all() {
      return answer(this.sql);
    }
    async run() {
      return answer(this.sql);
    }
  }
  class D1Database {
    prepare(sql) {
      return new D1PreparedStatement(sql);
    }
    async batch(statements) {
      return statements.map((s) => answer(s.sql));
    }
  }
  return new D1Database();
}

function requestFor(scenario) {
  // A workers.dev-style host, as deployed (the URL parser takes another path
  // for an IP address).
  const base = "https://aqm-bench.example.workers.dev";
  switch (scenario) {
    case "healthz":
      return () => new Request(`${base}/healthz`);
    case "unauth":
      return () => new Request(`${base}/otlp/v1/metrics`, { method: "POST", body: "{}" });
    case "ingest": {
      const body = fixturePacket();
      const auth = `Basic ${Buffer.from(`device:${SECRET}`).toString("base64")}`;
      return () =>
        new Request(`${base}/otlp/v1/metrics`, {
          method: "POST",
          body,
          headers: { authorization: auth, "content-type": "application/json", "content-length": String(Buffer.byteLength(body)) },
        });
    }
    case "latest":
      return () => new Request(`${base}/v1/latest`, { headers: { authorization: `Bearer ${SECRET}` } });
    case "scheduled":
      return null;
    default:
      throw new Error(`unknown scenario ${scenario}`);
  }
}

// "cron ok": the run logged its summary line with the expected D1 use.
const EXPECTED_STATUS = { healthz: 200, unauth: 401, ingest: 200, latest: 200, scheduled: "cron ok" };

// The scheduled run's controller, at minute 7 of this hour (not a cleanup run).
const controller = () => ({
  cron: "*/5 * * * *",
  scheduledTime: Math.floor(Date.now() / 3_600_000) * 3_600_000 + 7 * 60_000,
  type: "scheduled",
  noRetry() {},
});

async function child() {
  const logs = [];
  for (const level of ["log", "warn", "error", "info", "debug"]) console[level] = (...a) => logs.push(a.join(" "));
  const bytes = fs.readFileSync(opts.wasm);
  const kinds = kindsOf(opts.scenario);
  const requests = { [kinds.first]: requestFor(kinds.first), [kinds.rest]: requestFor(kinds.rest) };
  const env = {
    DB: fakeD1(),
    INGEST_PASSWORD: SECRET,
    READ_TOKEN: SECRET,
    ADMIN_TOKEN: `${SECRET}-admin`,
    PUSHOVER_URL: "http://127.0.0.1:9/1/messages.json",
  };
  const waits = [];
  const ctx = { waitUntil: (p) => waits.push(p), passThroughOnException() {} };

  // Node loads its fetch classes (Request, Response, Headers, streams) lazily
  // on first use, which costs tens of milliseconds; workerd has them built in.
  // Use them once before timing, so that cost does not land on the Worker.
  {
    for (const make of Object.values(requests)) await make?.().arrayBuffer().catch(() => {});
    const reader = new Request("http://127.0.0.1/", { method: "POST", body: "x" }).body.getReader();
    while (!(await reader.read()).done);
    const response = new Response("{}", { status: 201, headers: new Headers({ "content-type": "application/json" }) });
    response.headers.set("x", "y");
    await response.text();
    void new Response(null, { status: 204 });
    void new URL("http://127.0.0.1/v1/latest?device=x").searchParams.get("device");
    new TextDecoder("utf-8", { ignoreBOM: true }).decode(new TextEncoder().encode("warm"));
    await new Promise((resolve) => setTimeout(resolve, 0));
  }

  const times = {};
  let wall = performance.now();
  let cpu = process.cpuUsage();
  const mark = (phase) => {
    const nowWall = performance.now();
    const used = process.cpuUsage(cpu);
    times[phase] = { wall_ms: nowWall - wall, cpu_ms: (used.user + used.system) / 1000 };
    cpu = process.cpuUsage();
    wall = performance.now();
  };

  const module = new WebAssembly.Module(bytes);
  mark("compile");

  globalThis.__aqmBench = {
    module,
    cfw: {
      WorkerEntrypoint: class {
        constructor(c, e) {
          this.ctx = c;
          this.env = e;
        }
      },
      tracing: { getActiveSpan: () => undefined, withActiveSpan: (_span, cb) => cb() },
    },
  };
  // workerd has a global `addEventListener` (the shim listens for "error").
  globalThis.addEventListener ??= () => {};
  const crossings = opts.count ? countCrossings() : null;
  const worker = await import(pathToFileURL(opts.entry).href);
  mark("evaluate");

  const callOf = (kind) => async () => {
    const entry = new worker.default(ctx, env);
    if (kind === "scheduled") {
      const before = logs.length;
      await entry.scheduled(controller());
      const line = logs.slice(before).find((l) => l.startsWith("cron */5"));
      return line && /D1 2 queries/.test(line) ? "cron ok" : `cron log: ${line ?? "none"}`;
    }
    const response = await entry.fetch(requests[kind]());
    await response.text();
    return response.status;
  };
  const statuses = [];
  const counted = {};
  const first = callOf(kinds.first);
  const call = callOf(kinds.rest);
  const run = async (label, fn) => {
    crossings?.start();
    statuses.push(await fn());
    if (crossings) counted[label] = crossings.stop();
  };
  let firstProfile;
  if (opts["profile-first"]) {
    // Only in the extra profiling process: the profiler slows the call down.
    const { Session } = await import("node:inspector/promises");
    const session = new Session();
    session.connect();
    await session.post("Profiler.enable");
    await session.post("Profiler.setSamplingInterval", { interval: 50 });
    await session.post("Profiler.start");
    await run("first", first);
    firstProfile = summarizeProfile((await session.post("Profiler.stop")).profile);
    session.disconnect();
  } else await run("first", first);
  mark("first");
  await run("second", call);
  mark("second");
  for (let i = 0; i < 7; i++) statuses.push(await call());
  wall = performance.now();
  cpu = process.cpuUsage();
  statuses.push(await call());
  mark("tenth");
  // A young isolate: calls 11-40, averaged.
  for (let i = 0; i < 30; i++) statuses.push(await call());
  mark("calls_11_40");
  times.calls_11_40.cpu_ms /= 30;
  times.calls_11_40.wall_ms /= 30;
  // Steady state: calls 241-290, averaged (V8 has optimized the hot code).
  for (let i = 0; i < 200; i++) statuses.push(await call());
  wall = performance.now();
  cpu = process.cpuUsage();
  for (let i = 0; i < 50; i++) statuses.push(await call());
  mark("steady");
  times.steady.cpu_ms /= 50;
  times.steady.wall_ms /= 50;

  const ok = statuses[0] === EXPECTED_STATUS[kinds.first] && statuses.slice(1).every((s) => s === EXPECTED_STATUS[kinds.rest]);
  const panics = logs.filter((l) => /panicked|RuntimeError|unreachable/i.test(l)).length;
  process.stdout.write(`${JSON.stringify({ ok, statuses: [...new Set(statuses)], panics, logLines: logs.length, times, crossings: crossings ? counted : undefined, first_profile: firstProfile })}\n`);
  process.exit(0);
}

// --profile-first: V8's CPU profile (50 µs sampling) of the first call only,
// as self time by category and the functions with the most self time. A
// lazy wasm compile is charged to the frame that makes the first call.
const WASM_NAME = /\[[0-9a-f]{16}\]::|^wasm-function|^js-to-wasm|^wasm-to-js|^__wbindgen|^__wbg_/;
function summarizeProfile(profile) {
  const nodes = new Map(profile.nodes.map((n) => [n.id, n]));
  const cat = { wasm_ms: 0, js_ms: 0, program_ms: 0, gc_ms: 0 };
  const byFunction = new Map();
  profile.samples.forEach((id, i) => {
    const ms = (profile.timeDeltas[i] ?? 0) / 1000;
    const frame = nodes.get(id).callFrame;
    const name = frame.functionName || "(anonymous)";
    // The profiler's own start and stop calls are not the Worker's.
    if (name === "(idle)" || frame.url === "node:inspector") return;
    if (name === "(program)") cat.program_ms += ms;
    else if (name === "(garbage collector)") cat.gc_ms += ms;
    else if (frame.url?.startsWith("wasm://") || WASM_NAME.test(name)) cat.wasm_ms += ms;
    else cat.js_ms += ms;
    const key = `${name.replace(/\[[0-9a-f]{16}\]/g, "").slice(0, 110)}${frame.url && !frame.url.startsWith("wasm://") ? ` (${path.basename(frame.url)})` : ""}`;
    byFunction.set(key, (byFunction.get(key) ?? 0) + ms);
  });
  const top = [...byFunction.entries()].sort((a, b) => b[1] - a[1]).slice(0, 12);
  return { ...cat, top };
}

// --count: wraps every wasm import (wasm → JS call) and export (JS → wasm
// call) of the instance the shim creates, and counts calls by name. The
// wrappers slow everything down, so counting runs never report times.
function countCrossings() {
  let counts = null;
  const bump = (map, name) => map.set(name, (map.get(name) ?? 0) + 1);
  const short = (name) => /^__wbg_(.+?)_[0-9a-f]{16}$/.exec(name)?.[1] ?? name;
  const Original = WebAssembly.Instance;
  WebAssembly.Instance = function (module, imports) {
    const wrapped = {};
    for (const [ns, obj] of Object.entries(imports)) {
      wrapped[ns] = {};
      for (const [name, value] of Object.entries(obj)) {
        wrapped[ns][name] =
          typeof value === "function"
            ? function (...args) {
                if (counts) bump(counts.imports, short(name));
                return value.apply(this, args);
              }
            : value;
      }
    }
    const instance = new Original(module, wrapped);
    const exports = {};
    for (const [name, value] of Object.entries(instance.exports)) {
      exports[name] =
        typeof value === "function"
          ? (...args) => {
              if (counts) bump(counts.exports, name);
              return value(...args);
            }
          : value;
    }
    return { exports };
  };
  return {
    start() {
      counts = { imports: new Map(), exports: new Map() };
    },
    stop() {
      const out = {
        imports: [...counts.imports.values()].reduce((a, b) => a + b, 0),
        exports: [...counts.exports.values()].reduce((a, b) => a + b, 0),
        top_imports: [...counts.imports.entries()].sort((a, b) => b[1] - a[1]).slice(0, 12),
        top_exports: [...counts.exports.entries()].sort((a, b) => b[1] - a[1]).slice(0, 6),
      };
      counts = null;
      return out;
    },
  };
}

// ---------------------------------------------------------------------------
// Parent: build the entry module, run the children, summarize
// ---------------------------------------------------------------------------

// The shim imports `cloudflare:workers` and the wasm file as a module source;
// Node has neither, so they become globals the child provides.
function rewriteShim(text) {
  let out = text.replace(/import\s*\{([^}]*)\}\s*from\s*"cloudflare:workers";?/g, (_, names) => {
    const fields = names.split(",").map((n) => n.trim().replace(/\s+as\s+/, ":"));
    return `const{${fields.join(",")}}=globalThis.__aqmBench.cfw;`;
  });
  out = out.replace(/import\s+source\s+(\w+)\s+from\s*"\.\/index_bg\.wasm";?/, "const $1=globalThis.__aqmBench.module;");
  const left = out.match(/(^|[;}])\s*import\s*[\w{*\s]/m);
  if (left || !out.includes("globalThis.__aqmBench.module")) {
    throw new Error("index.js has an import this harness does not know; update rewriteShim()");
  }
  return out;
}

function runChild(entry, scenario, count = false, profile = false) {
  const flags = opts["node-flags"].split(/\s+/).filter(Boolean);
  const args = [...flags, SELF, "--child", "--scenario", scenario, "--entry", entry, "--wasm", opts.wasm];
  if (count) args.push("--count");
  if (profile) args.push("--profile-first");
  return new Promise((resolve, reject) => {
    const proc = spawn(process.execPath, args, { cwd: backendDir, stdio: ["ignore", "pipe", "pipe"] });
    let stdout = "";
    let stderr = "";
    proc.stdout.on("data", (c) => (stdout += c));
    proc.stderr.on("data", (c) => (stderr += c));
    const timer = setTimeout(() => proc.kill("SIGKILL"), 60000);
    proc.on("close", (code) => {
      clearTimeout(timer);
      const line = stdout.trim().split("\n").pop();
      try {
        if (code !== 0) throw new Error(`exit ${code}`);
        resolve(JSON.parse(line));
      } catch (err) {
        reject(new Error(`child (${scenario}) failed: ${err.message}\n${(stderr || stdout).slice(-1500)}`));
      }
    });
  });
}

const quantile = (sorted, q) => {
  const pos = (sorted.length - 1) * q;
  const lo = Math.floor(pos);
  const hi = Math.ceil(pos);
  return sorted[lo] + (sorted[hi] - sorted[lo]) * (pos - lo);
};

function summarize(values) {
  const s = [...values].sort((a, b) => a - b);
  return { median: quantile(s, 0.5), p25: quantile(s, 0.25), p75: quantile(s, 0.75), min: s[0], max: s[s.length - 1] };
}

async function parent() {
  if (!process.env.AQM_DEV_SHELL) {
    console.error("Run this inside the dev shell:  sh tools/dev-shell.sh node tools/bench-startup.mjs");
    return 2;
  }
  for (const file of [opts.wasm, opts.js]) {
    if (!fs.existsSync(file)) {
      console.error(`${file} does not exist. Build first:  sh tools/dev-shell.sh npm run build`);
      return 2;
    }
  }
  const runs = Number(opts.runs);
  const scenarios = opts.scenarios.split(",").map((s) => s.trim()).filter(Boolean);
  if (!Number.isInteger(runs) || runs < 1 || scenarios.some((s) => !SCENARIOS.includes(s))) {
    console.error(`--runs must be a positive integer and --scenarios a subset of ${SCENARIOS.join(",")}`);
    return 2;
  }
  const tmp = fs.mkdtempSync(path.join(opts["tmp-dir"] ?? os.tmpdir(), "aqm-bench-startup-"));
  try {
    const entry = path.join(tmp, "entry.mjs");
    fs.writeFileSync(entry, rewriteShim(fs.readFileSync(opts.js, "utf8")));

    const wasmBytes = fs.statSync(opts.wasm).size;
    console.log(`node ${process.version}, V8 ${process.versions.v8}; wasm ${wasmBytes} bytes; ${runs} fresh processes per scenario${opts["node-flags"] ? `; flags: ${opts["node-flags"]}` : ""}`);
    console.log("median [p25–p75] in ms; cpu = process CPU (all threads), wall = elapsed\n");
    const report = { node: process.version, v8: process.versions.v8, wasm_bytes: wasmBytes, node_flags: opts["node-flags"], runs, scenarios: {} };
    let failed = false;
    for (const scenario of scenarios) {
      const samples = [];
      for (let i = 0; i < runs; i++) samples.push(await runChild(entry, scenario));
      const bad = samples.filter((s) => !s.ok || s.panics > 0);
      if (bad.length) {
        failed = true;
        console.log(`${scenario}: ${bad.length} runs answered with an unexpected status or panicked: ${JSON.stringify(bad[0])}`);
      }
      const summary = {};
      for (const phase of PHASES) {
        summary[phase] = {
          cpu_ms: summarize(samples.map((s) => s.times[phase].cpu_ms)),
          wall_ms: summarize(samples.map((s) => s.times[phase].wall_ms)),
        };
      }
      const coldCpu = samples.map((s) => s.times.compile.cpu_ms + s.times.evaluate.cpu_ms + s.times.first.cpu_ms);
      const coldWall = samples.map((s) => s.times.compile.wall_ms + s.times.evaluate.wall_ms + s.times.first.wall_ms);
      summary.cold_total = { cpu_ms: summarize(coldCpu), wall_ms: summarize(coldWall) };
      const crossings = (await runChild(entry, scenario, true)).crossings;
      const firstProfile = opts["profile-first"] ? (await runChild(entry, scenario, false, true)).first_profile : undefined;
      report.scenarios[scenario] = { summary, crossings, first_profile: firstProfile, samples };

      const fmt = (x) => `${x.median.toFixed(2)} [${x.p25.toFixed(2)}–${x.p75.toFixed(2)}]`;
      console.log(`${scenario} (status ${samples[0].statuses.join(",")})`);
      for (const phase of [...PHASES, "cold_total"]) {
        const label = { cold_total: "compile+evaluate+first", calls_11_40: "calls 11-40 (each)", steady: "calls 241-290 (each)" }[phase] ?? phase;
        console.log(`  ${label.padEnd(24)} cpu ${fmt(summary[phase].cpu_ms).padEnd(24)} wall ${fmt(summary[phase].wall_ms)}`);
      }
      const c = crossings.second;
      const names = c.top_imports.slice(0, 8).map(([n, k]) => `${n} ${k}`).join(", ");
      console.log(`  boundary crossings, 2nd call: ${c.imports} wasm→JS, ${c.exports} JS→wasm (1st call: ${crossings.first.imports} / ${crossings.first.exports}); most: ${names}`);
      if (firstProfile) {
        const p = firstProfile;
        console.log(`  first call profiled: wasm ${p.wasm_ms.toFixed(2)}, js ${p.js_ms.toFixed(2)}, program ${p.program_ms.toFixed(2)}, gc ${p.gc_ms.toFixed(2)} ms; most self time:`);
        for (const [name, ms] of p.top) console.log(`    ${ms.toFixed(2).padStart(6)} ms  ${name}`);
      }
    }
    if (opts.json) {
      fs.writeFileSync(opts.json, `${JSON.stringify(report, null, 2)}\n`);
      console.log(`\nresults written to ${opts.json}`);
    }
    return failed ? 1 : 0;
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}

if (opts.child) {
  child().catch((err) => {
    process.stderr.write(`${err.stack ?? err}\n`);
    process.exit(1);
  });
} else {
  parent().then(
    (code) => process.exit(code),
    (err) => {
      console.error(`bench-startup aborted: ${err.stack ?? err}`);
      process.exit(1);
    },
  );
}
