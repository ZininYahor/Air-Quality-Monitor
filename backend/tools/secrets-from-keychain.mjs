#!/usr/bin/env node
// Uploads Worker secrets from the macOS Keychain to Cloudflare without showing
// or storing their values anywhere else. No dependencies.
//
//   sh tools/dev-shell.sh node tools/secrets-from-keychain.mjs NAME [NAME ...]
//
// Each NAME is read from the Keychain item with service `aqm-worker` and
// account NAME, and all of them go to `wrangler secret bulk` over stdin as one
// JSON object. Like `wrangler secret put`, this creates and deploys a new
// version of the Worker.
//
// Put a value into the Keychain first (the prompt hides the input):
//   security add-generic-password -U -s aqm-worker -a PUSHOVER_TOKEN -w
// or generate one:
//   security add-generic-password -U -s aqm-worker -a READ_TOKEN -w "$(openssl rand -hex 32)"

import { execFileSync, spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const SERVICE = "aqm-worker";
const backendDir = dirname(dirname(fileURLToPath(import.meta.url)));
const wranglerBin = join(backendDir, "node_modules", "wrangler", "bin", "wrangler.js");
if (!existsSync(wranglerBin)) {
  console.error(`local wrangler not found at ${wranglerBin}; run \`make backend-install\` first`);
  process.exit(1);
}
const names = process.argv.slice(2);
if (names.length === 0 || names.some((name) => !/^[A-Z][A-Z0-9_]*$/.test(name))) {
  console.error("usage: node tools/secrets-from-keychain.mjs NAME [NAME ...]  (names like PUSHOVER_TOKEN)");
  process.exit(2);
}

const secrets = {};
for (const name of names) {
  let value;
  try {
    value = execFileSync("/usr/bin/security", ["find-generic-password", "-s", SERVICE, "-a", name, "-w"], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
    }).replace(/\n$/, "");
  } catch {
    console.error(`${name}: no Keychain item with service ${SERVICE} and account ${name}`);
    process.exit(1);
  }
  if (value.trim() === "") {
    console.error(`${name}: the Keychain value is empty`);
    process.exit(1);
  }
  secrets[name] = value;
}

const wrangler = spawn(process.execPath, [wranglerBin, "secret", "bulk"], {
  cwd: backendDir,
  stdio: ["pipe", "inherit", "inherit"],
});
wrangler.on("error", (err) => {
  console.error(`could not start wrangler: ${err.message}`);
  process.exit(1);
});
wrangler.on("close", (code) => process.exit(code ?? 1));
wrangler.stdin.end(JSON.stringify(secrets));
