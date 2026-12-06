<p align="center">
  <img src="docs/banner.svg" width="800" alt="air quality monitor. ESP32-C6, SHT45, SPS30, Cloudflare Workers + D1, and Grafana Cloud. A dark telemetry banner showing live PM2.5 and temperature curves, 17 metrics every 50 s, a 242 KB gzipped Rust Wasm Worker, and 3 ms warm CPU.">
</p>

<p align="center">
  An ESP32-C6 indoor air quality node backed by a Rust Cloudflare Worker, D1 SQLite, Pushover alerts, and Grafana Cloud.<br>
  <a href="#quick-start">Quick start</a> · <a href="#hardware">Hardware</a> · <a href="#architecture">Architecture</a> · <a href="#telemetry--alerts">Telemetry &amp; alerts</a> · <a href="#benchmarks">Benchmarks</a> · <a href="#project-layout">Project layout</a> · <a href="#commands">Commands</a> · <a href="#known-problems">Known problems</a>
</p>

A Seeed XIAO ESP32-C6 reads temperature, humidity, particulate mass/counts, and case fan speed every 50 seconds and posts 17 OTLP/HTTP JSON metrics over TLS to a Rust WebAssembly Cloudflare Worker. The Worker keeps 30 days of history in D1 SQLite, evaluates threshold, offline, and missing-metric alert rules with Pushover delivery, exposes a compact JSON API for phone widgets, and optionally forwards each accepted packet straight to Grafana Cloud in the background.

## Quick start

All recurring tasks run from the repository root through the [Makefile](Makefile). Run `make help` to list every target and variable.

**Firmware.** Copy the credentials template, set your Wi-Fi and ingest password, and point `GRAFANA_ENDPOINT` in [config.cpp](firmware/air_quality_monitor/src/config/config.cpp) at your Worker hostname:

```sh
cp firmware/air_quality_monitor/secrets.example.h firmware/air_quality_monitor/secrets.h
make fw-test                                          # C++ host unit tests (no board needed)
make fw-build                                         # compile for XIAO ESP32-C6 and ESP32 Dev
make fw-ports                                         # list connected USB serial ports
make fw-flash PORT=/dev/cu.usbmodem2101               # compile and flash (BOARD=... overrides FQBN)
```

`fw-build` and `fw-flash` compile into a `0700` temporary directory that is removed on exit so compiled binaries containing `secrets.h` are not left on disk. If `arduino-cli` is not on your `PATH`, both targets fetch it automatically through Nix using the backend flake's pinned inputs.

**Backend.** Requires [Nix](https://nixos.org) with flakes enabled. The dev shell in [backend/flake.nix](backend/flake.nix) pins Rust (`wasm32-unknown-unknown`), Node.js, `worker-build`, `wasm-bindgen`, `binaryen`, and `esbuild` so nothing is installed globally.

```sh
make backend-install                                  # npm ci inside the Nix dev shell (Wrangler 4.170.0)
cp backend/.dev.vars.example backend/.dev.vars        # dummy local secrets; keep PUSHOVER_URL on 127.0.0.1
make db-migrate-local                                 # apply D1 migrations to local .wrangler/ state
make backend-test                                     # 508 Rust unit tests
make stub-pushover                                    # terminal 1: local Pushover stub on :8790
make backend-dev                                      # terminal 2: wrangler dev --test-scheduled on :8787
```

To deploy to Cloudflare (after `wrangler login`, `wrangler d1 create aqm`, and putting your `database_id` in [backend/wrangler.jsonc](backend/wrangler.jsonc)):

```sh
make db-migrate-remote
make secrets-sync SECRETS="INGEST_PASSWORD READ_TOKEN ADMIN_TOKEN PUSHOVER_TOKEN PUSHOVER_USER"
make deploy
make tail
```

> [!NOTE]
> The entire stack fits comfortably inside Cloudflare Workers Free and D1 Free (under 1% of daily D1 reads and ~5.3% of daily D1 writes at steady state), plus Grafana Cloud's free tier if forwarding is enabled. Pushover is a one-time $4.99 mobile app purchase after a 30-day trial (10,000 messages/month free).

<details>
<summary><b>Credentials, secrets, and full deployment runbook</b></summary>

- **Firmware secrets** (`firmware/air_quality_monitor/secrets.h`, git-ignored):
  - `SECRET_WIFI_SSID`, `SECRET_WIFI_PASSWORD` — local Wi-Fi credentials.
  - `SECRET_GRAFANA_USERNAME` — any non-empty string (the Worker ignores the Basic auth username).
  - `SECRET_GRAFANA_PASSWORD` — must match the Worker's `INGEST_PASSWORD`.
- **Worker secrets** (stored in Cloudflare Secrets or synced from macOS Keychain via `make secrets-sync`):
  - `INGEST_PASSWORD` — HTTP Basic auth password for `POST /otlp/v1/metrics`.
  - `READ_TOKEN` — Bearer token for `GET /v1/latest` and `GET /v1/alerts`.
  - `ADMIN_TOKEN` — Bearer token for read routes plus rule management and `POST /v1/alerts/test`.
  - `PUSHOVER_TOKEN`, `PUSHOVER_USER` — Pushover application token and user key.
  - `GRAFANA_ENDPOINT`, `GRAFANA_USERNAME`, `GRAFANA_PASSWORD` — optional; when all three are set, accepted packets are forwarded byte-for-byte to Grafana Cloud after replying `200 {}` to the sensor.
- **Step-by-step backend deployment and verification runbook** (including `curl` checks and D1 queries): [backend/README.md](backend/README.md).

</details>

## Hardware

<p align="center">
  <img src="docs/wiring.svg" width="740" alt="Wiring diagram for the Seeed XIAO ESP32-C6 with Adafruit SHT45 on D4/D5, Sensirion SPS30 on D9/D10, and Noctua 40 mm 5 V PWM fan on D2/D3, including top and underside board views, connection table, and 11 wiring notes.">
</p>
<p align="center"><sub>XIAO ESP32-C6 wiring: two I2C buses and a 5 V PWM case fan. Full notes in <a href="docs/wiring.svg">docs/wiring.svg</a>.</sub></p>

| Component | Interface / Address | XIAO ESP32-C6 Pins | Notes |
| --- | --- | --- | --- |
| **Seeed XIAO ESP32-C6** | USB-C (5 V VBUS), Wi-Fi 6 | — | `PartitionScheme=huge_app` (3 MB `app0`, 1.26 MB / 40% flash, 46 KB / 14% RAM); ESP32 Dev Module also supported (36% flash) |
| **Adafruit SHT45** | I2C `0x44` · 3.3 V | `D4` (GPIO22) SDA · `D5` (GPIO23) SCL | High-precision temperature and relative humidity via STEMMA QT; onboard pull-ups |
| **Sensirion SPS30** | I2C `0x69` · 5 V | `D9` (GPIO20) SDA · `D10` (GPIO18) SCL | PM1.0–10 mass & number concentration + typical particle size; pin 4 (`SEL`) tied to GND; NVS-backed 3.5-day fan-cleaning schedule |
| **Noctua 40 mm 5 V 4-pin PWM fan** | 25 kHz PWM + PCNT tach · 5 V | `D2` (GPIO2) PWM · `D3` (GPIO21) tach | Fixed 60% duty (~2,897 rpm); hardware PCNT rising-edge counter with 10 µs glitch filter and 3.3 V internal pull-up |

<details>
<summary><b>Board support, recovery, and wiring cautions</b></summary>

- **Pin voltage limits.** XIAO ESP32-C6 GPIOs are not 5 V tolerant. SHT45 `V+` must go to `3V3` (never `5V`), and on the Noctua 5 V fan the **yellow wire is +5 V** (spliced to SPS30 `VDD`), not SCL.
- **Two I2C buses on one controller.** The ESP32-C6 has only one general-purpose I2C controller (`Wire`; `Wire1` is LP I2C fixed to GPIO6/7). [i2c_bus.h](firmware/air_quality_monitor/src/hal/i2c_bus.h) switches `Wire` between the SHT45 and SPS30 pin pairs before each transaction while keeping internal pull-ups active. The ESP32 Dev Module build (`ARDUINO_ESP32_DEV`) uses `Wire` and `Wire1` separately.
- **SPS30 fan cleaning across power cycles.** The SPS30's built-in weekly cleaning counter resets on power loss. [fan_cleaning_schedule.h](firmware/air_quality_monitor/src/sensors/fan_cleaning_schedule.h) tracks measurement time in NVS every 10 minutes with a 240 s lead and triggers a 10 s fan cleaning every 3.5 days (`302,400 s`), ensuring a power cut can only advance the next cleaning rather than delay it.
- **Fault recovery.** Any sensor that fails 3 consecutive reads is marked not ready and re-initialized every 60 s. A hardware task watchdog resets the board if a single `loop()` pass exceeds 180 s (with `Serial.setTxTimeoutMs(1)` so closing a USB serial monitor cannot stall the loop). [send_restart_rule.h](firmware/air_quality_monitor/src/telemetry/send_restart_rule.h) restarts the board after 30 minutes with no HTTP answer from the server, 10 minutes with no working sensor, or 24 hours without an accepted `2xx` send; server `5xx` answers postpone the 30-minute restart because rebooting the MCU does not fix the backend.

</details>

## Architecture

```text
  Seeed XIAO ESP32-C6 (every 50 s, ~4.8 KB OTLP/HTTP JSON over TLS 1.2)
  SHT45 (T/RH) + SPS30 (PM) + Noctua PWM fan + Wi-Fi/Heap
                         │
                         │  POST /otlp/v1/metrics (Basic auth)
                         ▼
         Cloudflare Worker (Rust → Wasm, aqm-worker)
           ├── Synchronous (≤ 3 s D1 budget)
           │     ├── Parse OTLP JSON & enforce clock-skew rule (±10 min)
           │     ├── Write sample + device row to D1 (WITHOUT ROWID)
           │     └── Evaluate threshold & offline-recovery alert rules
           └── Async via ctx.wait_until (after HTTP 200 {} to sensor)
                 ├── Deliver fired / resolved alerts → Pushover API
                 └── Forward raw OTLP body → Grafana Cloud (optional)
                         │
         Cron trigger (*/5 * * * *)
           ├── Retry unsettled Pushover events (up to 1 h)
           ├── Evaluate offline & missing-metric rules
           └── Hourly: prune samples & alert_events older than 30 days
```

- **Decoupled ingest.** The sensor waits at most 5 s for an HTTP reply, and the Worker caps all D1 work at 3 s (returning `503` on overrun so the sensor does not mistake a slow database for a stuck Wi-Fi stack). Pushover and Grafana Cloud requests run in `ctx.wait_until` after the `200 {}` response is flushed.
- **Lazy Wasm compilation.** Each route handler and optional cron step is boxed as its own future (`Boxed<'a, T>` in [backend/crates/worker/src/lib.rs](backend/crates/worker/src/lib.rs)) so V8 compiles only the route being called on a cold isolate instead of a single monolithic dispatch function.
- **Design spec and dashboard.** The full backend architecture and schema rationale are documented in [docs/backend-design.html](docs/backend-design.html). An importable Grafana Cloud dashboard with EPA AQI breakpoints, 24 h PM2.5 averages, particle size distribution, and device health panels lives in [dashboards/grafana_dashboard.json](dashboards/grafana_dashboard.json).

## Telemetry & alerts

Every route except `/healthz` enforces HTTPS (except on loopback for local dev) and checks credentials with constant-time SHA-256 digest comparisons:

| Endpoint | Auth | Purpose |
| --- | --- | --- |
| `POST /otlp/v1/metrics` | Basic (`INGEST_PASSWORD`) | Ingest one OTLP/HTTP JSON batch (max 64 KB), run threshold alerts, trigger optional Grafana forwarding |
| `GET /v1/latest` | Bearer (`READ_TOKEN` or `ADMIN_TOKEN`) | Newest sample, online flag (≤ 150 s since last packet), and active alerts (`?device=<id>` optional) |
| `GET /v1/alerts` | Bearer (`READ_TOKEN` or `ADMIN_TOKEN`) | All active alerts across devices plus the newest 50 alert events |
| `GET /v1/alerts/rules` | Bearer (`ADMIN_TOKEN`) | List configured alert rules ordered by id |
| `PUT /v1/alerts/rules/{id}` | Bearer (`ADMIN_TOKEN`) | Create (`201`) or replace (`200`) rule `{id}` (max 4 KB body) |
| `DELETE /v1/alerts/rules/{id}` | Bearer (`ADMIN_TOKEN`) | Delete rule `{id}` and its state (`204`); past events stay in the journal |
| `POST /v1/alerts/test` | Bearer (`ADMIN_TOKEN`) | Send a test Pushover notification and report Pushover's status |
| `GET /healthz` | Public | Liveness check (`{"status":"ok"}`); touches neither D1 nor secrets |

<details>
<summary><b>All 17 metrics</b></summary>

Defined in [backend/crates/model/src/metrics.rs](backend/crates/model/src/metrics.rs) and stored as dedicated columns in `samples` (unknown metrics are preserved in `samples.extra` JSON):

| Metric | Source | Unit | Meaning |
| --- | --- | --- | --- |
| `temperature_celsius` | SHT45 | `°C` | Ambient temperature (high precision, heater off) |
| `humidity_percent` | SHT45 | `%` | Relative humidity |
| `pm1_0_mass` | SPS30 | `µg/m³` | PM1.0 mass concentration |
| `pm2_5_mass` | SPS30 | `µg/m³` | PM2.5 mass concentration |
| `pm4_0_mass` | SPS30 | `µg/m³` | PM4.0 mass concentration |
| `pm10_mass` | SPS30 | `µg/m³` | PM10 mass concentration |
| `pm0_5_count` | SPS30 | `#/cm³` | PM0.5 particle number concentration |
| `pm1_0_count` | SPS30 | `#/cm³` | PM1.0 particle number concentration |
| `pm2_5_count` | SPS30 | `#/cm³` | PM2.5 particle number concentration |
| `pm4_0_count` | SPS30 | `#/cm³` | PM4.0 particle number concentration |
| `pm10_count` | SPS30 | `#/cm³` | PM10 particle number concentration |
| `typical_particle_size` | SPS30 | `µm` | Typical aerosol particle size |
| `sps30_fan_cleaning_age` | SPS30 | `h` | Measurement hours since last fan cleaning (drops to 0 on clean) |
| `sps30_device_status` | SPS30 | — | Bitmask sum: `0` OK, `1` fan speed out of range, `2` laser fault, `4` fan fault |
| `case_fan_speed` | Noctua fan | `rpm` | Average tachometer speed over the previous send window |
| `wifi_rssi` | ESP32-C6 | `dBm` | Wi-Fi received signal strength |
| `heap_free` | ESP32-C6 | `By` | Free ESP32 heap memory |

</details>

<details>
<summary><b>Alert engine semantics</b></summary>

Implemented as pure state machines in [backend/crates/alerts/src/lib.rs](backend/crates/alerts/src/lib.rs):

- **Threshold rules (`kind: "threshold"`).** Evaluated synchronously on each newer sample (`ts > last_ts`). Uses a four-state machine (`ok → pending → firing → clearing → ok`) with `op` (`gt` / `lt`), optional `clear_at` hysteresis, and `hold_s` hold duration (0 s to 7 days) so short spikes neither fire nor flap.
- **Offline rules (`kind: "offline"`).** Evaluated on the 5-minute cron when `now - last_seen > hold_s` (minimum 150 s, maximum 7 days). Resolves immediately on the next accepted packet.
- **Missing-metric rules (`kind: "missing"`).** Evaluated on the 5-minute cron only while the device is online (so a full outage fires `offline` without duplicating per-metric alerts). `hold_s` is bounded to 150–3,600 s so lookbacks stay cheap in D1.
- **Pushover delivery & retries.** Each incident produces exactly two self-contained events (`fired` at the rule's `quiet` / `normal` / `high` priority, and `resolved` always at `quiet`). Events are claimed with a compare-and-swap on `attempts`; `5xx` and network errors are retried every 5 minutes for up to 1 hour (max 10 sends per cron run), while `4xx` refusals are recorded in `send_error` and never retried.

</details>

## Benchmarks

| Measurement | Result | Reference / Limit |
| --- | --- | --- |
| Firmware (`XIAO_ESP32C6`, `huge_app`) | 1,259,226 B flash · 46 KB RAM | 40% of 3 MB `app0` · 14% RAM |
| Firmware (`esp32` Dev Module, `huge_app`) | 1,158,636 B flash | 36% of 3 MB `app0` |
| Live telemetry cadence & packet | 50.04 s · ~4.8 KB JSON | 17 metrics per OTLP batch |
| Worker Wasm bundle (`index_bg.wasm`) | 688.8 KB raw · 234.8 KB gzip | — |
| Total Worker upload (Wasm + JS shim) | 716.3 KB raw · 242.1 KB gzip | 1.07% of 64 MiB Workers limit |
| Local V8 cold start (compile + eval + 1st req) | 12.3 ms ingest · 9.7 ms `/v1/latest` | Fresh Node/V8 process (`make bench-startup`) |
| Live Cloudflare startup & warm ingest CPU | 4 ms startup · 3 ms warm ingest | 10 ms Workers Free CPU limit (with Grafana forwarding) |
| D1 daily reads (30-day DB, 51,912 rows) | 24,072 rows/day | 0.48% of 5,000,000 Free limit |
| D1 daily writes (30-day DB, 51,912 rows) | 5,328 rows/day | 5.33% of 100,000 Free limit |
| Max D1 queries per invocation | 6 queries | 50 queries/invocation Free limit |
| Automated test coverage | 508 Rust · 356 Worker e2e · 4 C++ suites | 28,166 state-machine checks in `send_restart_rule` |

<details>
<summary><b>How these were measured</b></summary>

- **Firmware footprint & live cadence.** Compiled with `arduino-cli` (`--warnings all`) via `make fw-build`; cadence measured on the live XIAO ESP32-C6 node posting to `aqm-worker` over Wi-Fi.
- **Bundle size (`make bench-size`).** Parses `crates/worker/build/index_bg.wasm` and `index.js`, reporting raw size, gzip level 6 size, per-section breakdown, and largest Wasm functions.
- **Cold start (`make bench-startup`).** Spawns a fresh Node.js/V8 process per run to time `WebAssembly.Module` compilation, shim instantiation, and the first `ingest`, `/v1/latest`, `/healthz`, and `scheduled` calls against canned D1 fixtures.
- **D1 budget & query plans (`make bench-d1` / `make bench-workerd`).** Seeds a temporary local D1 database with 30 days of samples (51,840 active rows plus 72 expired rows for hourly pruning = 51,912 rows), wraps `env.DB` to tally real SQLite cursor `rows_read` / `rows_written`, runs `EXPLAIN QUERY PLAN` over every prepared statement to catch full table scans, and projects daily Free-plan usage. `samples` and `alert_state` use `WITHOUT ROWID` clustered primary keys so point reads and hourly range deletes touch only the target rows.
- **Live Cloudflare CPU (`make tail-json`).** Read directly from Cloudflare's `cpuTime` and `Worker Startup Time` telemetry on live `sensor-001` traffic with four alert rules enabled and Grafana Cloud forwarding active.

</details>

## Project layout

```text
.
├── Makefile                             # Unified entry point for firmware, backend, benches, and ops
├── firmware/
│   ├── air_quality_monitor/
│   │   ├── air_quality_monitor.ino      # Main setup/loop, NTP sync, watchdog, recovery orchestration
│   │   ├── secrets.example.h            # Template for Wi-Fi and ingest credentials
│   │   └── src/
│   │       ├── config/                  # Pin maps, intervals, timeouts, endpoint (config.h / config.cpp)
│   │       ├── hal/                     # Shared-controller I2C bus switcher (i2c_bus.h)
│   │       ├── net/                     # Wi-Fi connection and reconnect helpers
│   │       ├── sensors/                 # SHT45, SPS30 + fan cleaning, Noctua PWM/PCNT fan, device health, registry
│   │       └── telemetry/               # OTLP/HTTP JSON builder, HTTPS client, send-restart state machine
│   └── test/                            # Host C++17 unit tests, golden OTLP fixture, multi-board build script
├── backend/
│   ├── flake.nix                        # Reproducible Nix dev shell (Rust wasm32, Node, worker-build, binaryen)
│   ├── wrangler.jsonc                   # Cloudflare Worker config, D1 binding, */5 cron, observability
│   ├── .dev.vars.example                # Local wrangler dev variables template
│   ├── migrations/                      # D1 SQLite schema (0001_init.sql, partial unsent-events index)
│   ├── crates/
│   │   ├── model/                       # Shared domain types, 17-metric catalog, API JSON shapes
│   │   ├── otlp/                        # OTLP/HTTP JSON parser and clock-skew clamping
│   │   ├── alerts/                      # Pure threshold, offline, and missing-metric state machines + validator
│   │   ├── worker/                      # Cloudflare Worker entry, auth, routes, D1 storage, cron, Pushover, Grafana forwarder
│   │   └── bench/                       # Native Rust CPU microbenchmarks
│   ├── tools/                           # dev-shell, worker-build, local stubs, 356-check e2e suite, bench scripts, keychain sync
│   └── README.md                        # Detailed backend deployment and operations runbook (Russian)
├── dashboards/
│   └── grafana_dashboard.json           # Grafana Cloud dashboard (EPA AQI, PM mass/counts, T/RH, fan, device health)
└── docs/
    ├── banner.svg                       # Repository header graphic
    ├── wiring.svg                       # XIAO ESP32-C6 + SHT45 + SPS30 + Noctua fan wiring diagram
    └── backend-design.html              # Full backend architecture and data-model specification
```

## Commands

| Target | What it does |
| --- | --- |
| `make help` | List all targets and configurable variables (`BOARD`, `PORT`, `SECRETS`) |
| `make test` | Run C++ host tests (`fw-test`) and Rust workspace tests (`backend-test`) |
| `make check` | Full offline verification: host tests, `cargo fmt`, `clippy -D warnings`, Rust tests, both boards build, Wasm build |
| `make fw-test` | Compile and run the 4 C++17 host test suites against [firmware/test/otlp_payload_golden.json](firmware/test/otlp_payload_golden.json) |
| `make fw-build` | Compile firmware with `--warnings all` for XIAO ESP32-C6 and ESP32 Dev Module |
| `make fw-flash` | Compile and upload firmware to `BOARD` on `PORT` using an auto-cleaned `0700` temp dir |
| `make fw-ports` | List connected USB serial boards via `arduino-cli board list` |
| `make backend-install` | Run `npm ci` inside the Nix dev shell |
| `make backend-test` | Run `cargo test --workspace` (508 tests) |
| `make backend-build` | Build the release Wasm Worker bundle (`crates/worker/build/`) |
| `make backend-dev` | Start local `wrangler dev --test-scheduled` (pair with `make stub-pushover` / `make stub-grafana`) |
| `make backend-e2e` | Run the isolated 356-check end-to-end suite against local `workerd` and stubs |
| `make bench` | Run `bench-size`, `bench-startup`, and `bench-d1` (`bench-workerd` adds a V8 CPU profile) |
| `make db-migrate-local` / `db-migrate-remote` | Apply D1 migrations locally or to production Cloudflare D1 (`db-list-remote`, `db-info` inspect remote state) |
| `make secrets-sync SECRETS="..."` | Upload named Worker secrets straight from macOS Keychain via `wrangler secret bulk` |
| `make deploy` | Build and deploy `aqm-worker` to Cloudflare (`secrets-list` checks configured secret names) |
| `make tail` / `make tail-json` | Stream live Cloudflare Worker logs (`pretty` or `json` with `cpuTime`) |

## Made with AI

Most of the code, tests, benchmarks, wiring diagram, and documentation in this repository were written with AI coding agents (Claude Code and Antigravity). The author directed the hardware build, architecture decisions, alert rules, and which changes shipped.

Changes are checked against the C++ host suites, the Rust and local `workerd` e2e suites, multi-board compilation with `-Wall`, and live hardware telemetry, but no person has audited every line by hand.

## Known problems

- **Single-device focus.** The D1 schema and API handle multiple `device_id` keys, but the firmware config, [Grafana dashboard](dashboards/grafana_dashboard.json), and Free-plan D1 estimates are sized around one home sensor.
- **No built-in web UI.** Historical charts rely on Grafana Cloud (via optional Worker forwarding and [dashboards/grafana_dashboard.json](dashboards/grafana_dashboard.json)); direct access is JSON-only (`GET /v1/latest` and `GET /v1/alerts`).
- **Credentials in flash and no OTA.** Wi-Fi credentials and `INGEST_PASSWORD` live in `secrets.h` compiled into flash, and TLS verification relies on the ESP-IDF root CA bundle shipped in the ESP32 Arduino core. Rotating `INGEST_PASSWORD` or refreshing root CAs requires reflashing over USB.
- **Cold-start CPU spikes on Cloudflare Free.** Warm ingests use ~3 ms CPU (under the 10 ms Free limit), while a cold isolate compiling Wasm lazily can occasionally exceed 10 ms. Cloudflare has accepted those requests (`outcome: "ok"`), but that is observed behavior rather than a guarantee; sustained `1102` errors would require either further cold-path trimming or Workers Paid.
- **No on-device buffering.** Samples that fail to send during a Wi-Fi or backend outage are dropped rather than spooled in flash.
- **Russian alert strings.** Pushover notification templates and `PUT /v1/alerts/rules/{id}` validation errors in `backend/crates/alerts` are currently written in Russian.

<br>

<p align="center"><sub>ESP32-C6 · SHT45 · SPS30 · Noctua 5 V PWM · Cloudflare Workers + D1 · Grafana Cloud</sub></p>
