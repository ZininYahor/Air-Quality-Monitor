#!/usr/bin/env node
// Size report of the built Worker, so that a size regression is visible.
// No dependencies.
//
//   sh tools/dev-shell.sh node tools/bench-size.mjs [--top 25] [--json <path>] [--wasm <path>] [--js <path>]
//   (or: npm run bench:size)
//
// Assumes the Worker is built (`sh tools/dev-shell.sh npm run build`).
//
// Reports:
// - raw and gzip size of index_bg.wasm and the JS shim index.js (gzip: Node's
//   zlib at level 6, the `gzip` CLI default; the CLI adds the file name to its
//   header, so `gzip -6` prints 14 bytes more for index_bg.wasm);
// - the wasm sections (code, data, the `name` custom section, ...);
// - the code section by crate, from the function names in the `name` section
//   (demangled by wasm-bindgen): `aqm_worker::ingest::...` counts for
//   aqm_worker, `<serde_json::de::Deserializer<R> as ...>::...` for serde_json,
//   `core::ptr::drop_in_place<...>` for core;
// - the largest functions. A large function matters for cold starts: V8
//   compiles wasm lazily, one whole function at its first call.
//
// The Workers limit is on the uncompressed size (64 MiB, Free and Paid; see
// https://developers.cloudflare.com/workers/platform/limits/). If the build
// has no `name` section (stripped), the per-crate table falls back to
// function indices and says so.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import zlib from "node:zlib";

const backendDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const { values: opts } = parseArgs({
  options: {
    top: { type: "string", default: "25" },
    json: { type: "string" },
    wasm: { type: "string", default: path.join(backendDir, "crates", "worker", "build", "index_bg.wasm") },
    js: { type: "string", default: path.join(backendDir, "crates", "worker", "build", "index.js") },
  },
});

const SECTION_NAMES = ["custom", "type", "import", "function", "table", "memory", "global", "export", "start", "element", "code", "data", "data count", "tag"];
const MIB64 = 64 * 1024 * 1024;

class Reader {
  constructor(bytes, pos = 0, end = bytes.length) {
    this.b = bytes;
    this.p = pos;
    this.end = end;
  }
  u8() {
    return this.b[this.p++];
  }
  uleb() {
    let result = 0;
    let shift = 0;
    for (;;) {
      const byte = this.b[this.p++];
      result += (byte & 0x7f) * 2 ** shift;
      if ((byte & 0x80) === 0) return result;
      shift += 7;
    }
  }
  name() {
    const n = this.uleb();
    const s = this.b.toString("utf8", this.p, this.p + n);
    this.p += n;
    return s;
  }
  skipLimits() {
    const flags = this.u8();
    this.uleb();
    if (flags & 1) this.uleb();
  }
}

function parseWasm(bytes) {
  if (bytes.readUInt32LE(0) !== 0x6d736100) throw new Error("not a wasm file");
  const r = new Reader(bytes, 8);
  const sections = [];
  let importedFunctions = 0;
  const bodies = [];
  const names = new Map();
  while (r.p < bytes.length) {
    const id = r.u8();
    const size = r.uleb();
    const start = r.p;
    const end = start + size;
    let label = SECTION_NAMES[id] ?? `unknown ${id}`;
    if (id === 0) {
      const sub = new Reader(bytes, start, end);
      label = `custom "${sub.name()}"`;
      if (label === 'custom "name"') readNames(bytes, sub.p, end, names);
    } else if (id === 2) {
      const s = new Reader(bytes, start, end);
      const count = s.uleb();
      for (let i = 0; i < count; i++) {
        s.name();
        s.name();
        const kind = s.u8();
        if (kind === 0) {
          importedFunctions++;
          s.uleb();
        } else if (kind === 1) {
          s.u8();
          s.skipLimits();
        } else if (kind === 2) s.skipLimits();
        else if (kind === 3) {
          s.u8();
          s.u8();
        } else if (kind === 4) {
          s.u8();
          s.uleb();
        } else throw new Error(`unknown import kind ${kind}`);
      }
    } else if (id === 10) {
      const s = new Reader(bytes, start, end);
      const count = s.uleb();
      for (let i = 0; i < count; i++) {
        const bodySize = s.uleb();
        bodies.push({ index: importedFunctions + i, size: bodySize });
        s.p += bodySize;
      }
    }
    sections.push({ id, name: label, bytes: size + (start - (r.p - 0)) });
    sections[sections.length - 1].bytes = end - start;
    r.p = end;
  }
  return { sections, importedFunctions, bodies, names };
}

function readNames(bytes, pos, end, names) {
  const r = new Reader(bytes, pos, end);
  while (r.p < end) {
    const sub = r.u8();
    const size = r.uleb();
    const subEnd = r.p + size;
    if (sub === 1) {
      const count = r.uleb();
      for (let i = 0; i < count; i++) {
        const index = r.uleb();
        names.set(index, r.name());
      }
    }
    r.p = subEnd;
  }
}

// The crate a demangled Rust name belongs to.
function crateOf(name) {
  if (name === undefined) return "(no name)";
  let s = name.trim();
  for (;;) {
    if (s.startsWith("<")) s = s.slice(1);
    else if (s.startsWith("&")) s = s.slice(1).replace(/^mut\s+/, "");
    else if (s.startsWith("dyn ")) s = s.slice(4);
    else if (s.startsWith("[") || s.startsWith("(")) s = s.slice(1);
    else break;
  }
  // `<f64 as core::fmt::Display>::fmt`: a trait impl for a primitive type
  // belongs to the trait's crate.
  const primitive = /^(?:[iu](?:8|16|32|64|128|size)|f32|f64|bool|char|str|\(\))\s+as\s+/.exec(s);
  if (primitive) s = s.slice(primitive[0].length);
  // Names carry the crate hash: `aqm_worker[189eab4868ee322c]::ingest::...`.
  const m = /^([A-Za-z_][A-Za-z0-9_]*)(?:\[[0-9a-f]+\])?::/.exec(s);
  if (m) return m[1];
  if (/^__wbindgen|^__wbg|^__externref/.test(s)) return "(wasm-bindgen glue)";
  return "(other)";
}

const gz = (buf) => zlib.gzipSync(buf, { level: 6 }).length;

function main() {
  for (const file of [opts.wasm, opts.js]) {
    if (!fs.existsSync(file)) {
      console.error(`${file} does not exist. Build first:  sh tools/dev-shell.sh npm run build`);
      return 2;
    }
  }
  const wasm = fs.readFileSync(opts.wasm);
  const js = fs.readFileSync(opts.js);
  const top = Number(opts.top);
  const parsed = parseWasm(wasm);

  const files = [
    { file: path.relative(backendDir, opts.wasm), raw: wasm.length, gzip: gz(wasm) },
    { file: path.relative(backendDir, opts.js), raw: js.length, gzip: gz(js) },
  ];
  const totalRaw = wasm.length + js.length;
  console.log("Files (gzip: zlib level 6)");
  for (const f of files) console.log(`  ${f.file.padEnd(36)} ${String(f.raw).padStart(9)} raw  ${String(f.gzip).padStart(9)} gzip`);
  console.log(`  ${"total".padEnd(36)} ${String(totalRaw).padStart(9)} raw  ${String(files[0].gzip + files[1].gzip).padStart(9)} gzip  (${((totalRaw / MIB64) * 100).toFixed(2)} % of the 64 MiB limit)`);

  console.log("\nwasm sections");
  for (const s of parsed.sections) console.log(`  ${s.name.padEnd(36)} ${String(s.bytes).padStart(9)}  ${((s.bytes / wasm.length) * 100).toFixed(1).padStart(5)} %`);

  const haveNames = parsed.names.size > 0;
  const codeBytes = parsed.bodies.reduce((a, b) => a + b.size, 0);
  const byCrate = new Map();
  for (const body of parsed.bodies) {
    const crate = haveNames ? crateOf(parsed.names.get(body.index)) : "(stripped: no names)";
    const entry = byCrate.get(crate) ?? { crate, bytes: 0, functions: 0 };
    entry.bytes += body.size;
    entry.functions += 1;
    byCrate.set(crate, entry);
  }
  const crates = [...byCrate.values()].sort((a, b) => b.bytes - a.bytes);
  console.log(`\ncode section by crate (${parsed.bodies.length} functions, ${codeBytes} bytes of bodies${haveNames ? "" : "; no name section"})`);
  for (const c of crates) console.log(`  ${c.crate.padEnd(36)} ${String(c.bytes).padStart(9)}  ${((c.bytes / codeBytes) * 100).toFixed(1).padStart(5)} %  ${String(c.functions).padStart(5)} fns`);

  const largest = [...parsed.bodies].sort((a, b) => b.size - a.size).slice(0, top);
  console.log(`\nlargest ${top} functions`);
  for (const f of largest) {
    const name = parsed.names.get(f.index) ?? `function[${f.index}]`;
    console.log(`  ${String(f.size).padStart(8)}  ${name.length > 110 ? `${name.slice(0, 107)}...` : name}`);
  }

  if (opts.json) {
    const report = {
      files,
      total_raw: totalRaw,
      limit_bytes: MIB64,
      sections: parsed.sections,
      code_bytes: codeBytes,
      functions: parsed.bodies.length,
      has_names: haveNames,
      crates,
      largest: largest.map((f) => ({ index: f.index, bytes: f.size, name: parsed.names.get(f.index) ?? null })),
    };
    fs.writeFileSync(opts.json, `${JSON.stringify(report, null, 2)}\n`);
    console.log(`\nresults written to ${opts.json}`);
  }
  return 0;
}

process.exit(main());
