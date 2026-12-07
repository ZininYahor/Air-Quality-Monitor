#!/bin/sh
# Builds crates/worker for wasm32 with worker-build (called by `npm run build`
# and by Wrangler's build step). Runs only inside the project's dev shell
# (tools/dev-shell.sh): outside it, worker-build could
# fall back to `rustup target add` or download tools into ~/Library/Caches.
set -eu

if [ -z "${AQM_DEV_SHELL:-}" ]; then
  echo "error: run this inside the dev shell: sh tools/dev-shell.sh npm run build" >&2
  exit 1
fi
for var in WASM_BINDGEN_BIN WASM_OPT_BIN ESBUILD_BIN; do
  eval "path=\${$var:-}"
  if [ -z "$path" ] || [ ! -x "$path" ]; then
    echo "error: $var does not point at an executable; re-enter the dev shell" >&2
    exit 1
  fi
done
sysroot=$(rustc --print sysroot)
if [ ! -d "$sysroot/lib/rustlib/wasm32-unknown-unknown" ]; then
  echo "error: rustc at $sysroot has no wasm32-unknown-unknown target; re-enter the dev shell" >&2
  exit 1
fi

cd "$(dirname "$0")/../crates/worker"
# Compact SHA-256 loop cuts sha2::compress256 from ~8.2 KB to ~0.7 KB in Wasm,
# slashing cold-start Liftoff compile time on every authenticated request.
export RUSTFLAGS="${RUSTFLAGS:-} --cfg sha2_backend_soft=\"compact\""
worker-build "$@"
# Strip custom debug/name/producers sections (~185 KB, 25% of index_bg.wasm)
# unless AQM_KEEP_WASM_NAMES=1 is set for symbol-level profiling.
if [ -z "${AQM_KEEP_WASM_NAMES:-}" ] && [ -f build/index_bg.wasm ]; then
  "$WASM_OPT_BIN" --strip-debug --strip-producers -Os build/index_bg.wasm -o build/index_bg.wasm
fi
