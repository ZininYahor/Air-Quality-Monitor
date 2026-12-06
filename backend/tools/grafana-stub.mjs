#!/usr/bin/env node
// Local stand-in for Grafana Cloud's OTLP endpoint, so local runs and tests
// never reach the real service. No dependencies; listens on 127.0.0.1 only.
//
//   node tools/grafana-stub.mjs [--port 8791] [--status 200]
//
// Point the Worker at it with
//   GRAFANA_ENDPOINT=http://127.0.0.1:8791/otlp/v1/metrics
//   GRAFANA_USERNAME=<anything>  GRAFANA_PASSWORD=<anything>
// (an endpoint with an http:// scheme is used as it is).
//
// Every request outside /__stub/ is recorded and answered according to the
// current mode:
//   200          {}
//   4xx          {"message":"stub refusal (HTTP N)"}
//   5xx          plain-text body
//   drop: true   the connection is closed without an answer
//   delay_ms     wait this long before answering
//
// A record holds the method, path, content type, the Authorization header as
// received (dummy credentials only; never print it), the body as text and its
// length and SHA-256 (to compare with what the sender posted).
//
// Control endpoints (JSON):
//   GET    /__stub/requests  recorded requests, oldest first
//   DELETE /__stub/requests  forget them
//   GET    /__stub/mode      current mode
//   PUT    /__stub/mode      e.g. {"status":500,"delay_ms":3000}
//                            fields not given are reset to their defaults

import { createHash } from "node:crypto";
import { createServer } from "node:http";
import { parseArgs } from "node:util";

const { values: args } = parseArgs({
  options: {
    port: { type: "string", default: process.env.STUB_PORT ?? "8791" },
    status: { type: "string", default: process.env.STUB_STATUS ?? "200" },
  },
});

const DEFAULT_MODE = { status: 200, drop: false, delay_ms: 0 };

let mode = { ...DEFAULT_MODE, status: Number(args.status) };
let requests = [];
let counter = 0;

function sendJson(res, status, value) {
  const body = JSON.stringify(value);
  res.writeHead(status, {
    "content-type": "application/json",
    "content-length": Buffer.byteLength(body),
  });
  res.end(body);
}

function readBody(req) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    req.on("data", (chunk) => chunks.push(chunk));
    req.on("end", () => resolve(Buffer.concat(chunks)));
    req.on("error", reject);
  });
}

function parseJson(text) {
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}

function setMode(input) {
  const next = { ...DEFAULT_MODE, ...input };
  const status = Number(next.status);
  if (!Number.isInteger(status) || status < 100 || status > 599) {
    throw new Error("status must be an HTTP status between 100 and 599");
  }
  mode = {
    status,
    drop: Boolean(next.drop),
    delay_ms: Math.max(0, Number(next.delay_ms) || 0),
  };
}

async function control(req, res, path) {
  if (path === "/__stub/requests" && req.method === "GET") {
    return sendJson(res, 200, requests);
  }
  if (path === "/__stub/requests" && req.method === "DELETE") {
    requests = [];
    return sendJson(res, 200, { cleared: true });
  }
  if (path === "/__stub/mode" && req.method === "GET") {
    return sendJson(res, 200, mode);
  }
  if (path === "/__stub/mode" && (req.method === "PUT" || req.method === "POST")) {
    const input = parseJson((await readBody(req)).toString("utf8"));
    if (input === null || typeof input !== "object") {
      return sendJson(res, 400, { error: "body must be a JSON object" });
    }
    try {
      setMode(input);
    } catch (err) {
      return sendJson(res, 400, { error: err.message });
    }
    return sendJson(res, 200, mode);
  }
  return sendJson(res, 404, { error: "unknown stub control endpoint" });
}

async function grafana(req, res, path) {
  const body = await readBody(req);
  const current = { ...mode };
  counter += 1;
  const id = `stub-${counter}`;
  requests.push({
    id,
    received_at: new Date().toISOString(),
    method: req.method,
    path,
    content_type: req.headers["content-type"] ?? null,
    authorization: req.headers["authorization"] ?? null,
    body: body.toString("utf8"),
    length: body.length,
    sha256: createHash("sha256").update(body).digest("hex"),
    answered: current.drop ? "dropped" : current.status,
  });
  console.log(`${id} ${req.method} ${path} -> ${current.drop ? "dropped" : current.status}`);

  if (current.delay_ms > 0) {
    await new Promise((resolve) => setTimeout(resolve, current.delay_ms));
  }
  if (current.drop) {
    req.socket.destroy();
    return;
  }
  const { status } = current;
  if (status >= 200 && status < 300) {
    return sendJson(res, status, {});
  }
  if (status >= 400 && status < 500) {
    return sendJson(res, status, { message: `stub refusal (HTTP ${status})` });
  }
  res.writeHead(status, { "content-type": "text/plain" });
  res.end(`stub answer (HTTP ${status})`);
}

const server = createServer((req, res) => {
  const path = new URL(req.url ?? "/", "http://stub").pathname;
  const handler = path.startsWith("/__stub/") ? control : grafana;
  handler(req, res, path).catch((err) => {
    console.error(err);
    if (!res.headersSent) sendJson(res, 500, { error: String(err) });
  });
});

server.listen(Number(args.port), "127.0.0.1", () => {
  console.log(`grafana stub on http://127.0.0.1:${args.port} (answering ${mode.status})`);
});
