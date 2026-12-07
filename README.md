<p align="center">
  <img src="docs/banner.svg" width="800" alt="air quality monitor: ESP32-C6, SHT45, SPS30, Noctua 5 V PWM fan, Rust Cloudflare Worker, D1 SQLite, Pushover, and Grafana Cloud.">
</p>

<p align="center">
  ESP32-C6 indoor air quality node · Rust Wasm Cloudflare Worker · D1 SQLite · Pushover · Grafana Cloud<br>
  <a href="#dashboard">Dashboard</a> · <a href="#architecture">Architecture</a> · <a href="#hardware">Hardware</a> · <a href="#benchmarks">Benchmarks</a> · <a href="#quick-start">Quick start</a> · <a href="#api">API</a>
</p>

A Seeed XIAO ESP32-C6 reads temperature, humidity, particulate matter, and case fan RPM every 50 seconds and sends 17 OTLP/HTTP JSON metrics over TLS to a Rust WebAssembly Cloudflare Worker. The Worker stores 30 days of history in D1, evaluates threshold/offline/missing-metric alerts via Pushover, serves a JSON API for widgets, and forwards packets to Grafana Cloud in the background.

## Dashboard

<p align="center">
  <img src="docs/dashboard.svg" width="800" alt="Grafana Cloud Air Quality Monitor dashboard rendered from live 18-hour telemetry: EPA Good status, PM2.5/PM10/PM1.0 history, Temperature and Humidity curves, particle size distribution, SPS30 fan cleaning cycle, case fan RPM, Wi-Fi RSSI, and free heap.">
</p>
<p align="center"><sub>Rendered from live 18-hour telemetry of the 25-panel <a href="dashboards/grafana_dashboard.json">Grafana Cloud dashboard</a> (EPA AQI, 24 h averages, particle size distribution, device health).</sub></p>

## Architecture

<p align="center">
  <img src="docs/architecture.svg" width="800" alt="End-to-end architecture: XIAO ESP32-C6 posting 17 OTLP metrics every 50 s to a Rust Wasm Cloudflare Worker (222 KB gz, 2-3 ms CPU) with D1 SQLite storage, async Grafana Cloud forwarding, Pushover alerts, 5-minute cron checks, and JSON widget API.">
</p>

- **Fast edge reply:** the Worker caps D1 work at `3 s` (`503` on overrun) and runs Pushover + Grafana Cloud forwarding in `ctx.wait_until` after replying `200 {}`.
- **Single-crossing D1 & lazy Wasm:** batched JSON bridge to D1, direct `web_sys::Response`, and boxed route futures keep cold starts lean and warm CPU at `2–3 ms`.
- **Full spec:** schema, CAS alert state machines, and design rationale in [docs/backend-design.html](docs/backend-design.html).

## Hardware

<p align="center">
  <img src="docs/wiring.svg" width="760" alt="Wiring diagram for Seeed XIAO ESP32-C6 with Adafruit SHT45 on D4/D5, Sensirion SPS30 on D9/D10, and Noctua 40 mm 5 V PWM fan on D2/D3.">
</p>

| Component | Bus / Power | XIAO ESP32-C6 Pins | Role |
| --- | --- | --- | --- |
| **Seeed XIAO ESP32-C6** | USB-C 5 V · Wi-Fi 6 | — | `huge_app` (39% flash, 14% RAM); ESP32 Dev also supported |
| **Adafruit SHT45** | I2C `0x44` · `3V3` | `D4` (GPIO22) SDA · `D5` (GPIO23) SCL | High-precision temperature & humidity |
| **Sensirion SPS30** | I2C `0x69` · `5V` | `D9` (GPIO20) SDA · `D10` (GPIO18) SCL | PM1.0–10 mass/counts, particle size, 3.5-day NVS fan cleaning |
| **Noctua 40 mm 5 V PWM** | 25 kHz PWM · `5V` | `D2` (GPIO2) PWM · `D3` (GPIO21) tach | Fixed 60% duty (~2,855 rpm), hardware PCNT tach (10 µs glitch filter) |

<details>
<summary><b>Wiring cautions, shared I2C bus, and fault recovery</b></summary>

- **3.3 V GPIOs:** never power SHT45 from `5V`; on the Noctua 5 V fan the yellow wire is `+5V`, not SCL.
- **Shared I2C controller:** ESP32-C6 has one general-purpose I2C (`Wire`), switched between SHT45 and SPS30 pins with idle pull-ups and 9-clock stuck-SDA recovery ([i2c_bus.h](firmware/air_quality_monitor/src/hal/i2c_bus.h)).
- **Recovery:** 3 failed reads trigger 60 s re-init; 180 s task watchdog; auto-restart after 30 min without HTTP answer, 10 min without working sensors, or 24 h without an accepted `2xx` ([send_restart_rule.h](firmware/air_quality_monitor/src/telemetry/send_restart_rule.h)).

</details>

## Benchmarks

<p align="center">
  <img src="docs/benchmarks.svg" width="800" alt="Benchmark improvements and Cloudflare Free-tier headroom: ESP32 OTLP build 9.1x faster (35.1 to 3.87 us, 0 B heap), Worker wasm-to-JS crossings cut 85 percent (426 to 65), Wasm binary 541 KB, live Cloudflare CPU 2-3 ms out of 10 ms limit, D1 daily reads 0.48 percent and writes 5.33 percent.">
</p>

| Metric | Value | Limit / Notes |
| --- | --- | --- |
| Live Cloudflare ingest CPU | **2–3 ms** warm · 5 ms startup | 10 ms Workers Free limit (with Grafana forward) |
| Worker bundle (`index_bg.wasm` + JS) | **541 KB** raw · **226 KB** gzip | 0.85% of 64 MiB limit (`65` wasm→JS crossings/ingest) |
| D1 daily usage (30-day DB, 51,912 rows) | **24k** reads · **5.3k** writes | **0.48%** reads / **5.33%** writes of Free daily limits |
| ESP32 OTLP serializer (17 metrics) | **3.87 µs** (host `-O2`) · **0 B** heap | Zero-DOM streaming writer; no `ArduinoJson` dependency |
| ESP32-C6 footprint & cadence | **1.25 MB** flash (39%) · **50.0 s** | 46 KB static RAM (14%), ~256 KiB free heap |
| Automated tests | **508** Rust · **356** e2e · **4** C++ suites | Includes 28,166 state-machine checks + golden OTLP test |

<details>
<summary><b>How benchmarks are measured</b></summary>

- `make bench-size` — raw/gzip bundle size and Wasm section breakdown.
- `make bench-startup` — 25 fresh Node/V8 processes per route measuring compile, instantiate, cold/warm CPU, and JS↔Wasm crossings.
- `make bench-d1` / `make bench-workerd` — local D1 seeded with 51,912 rows, real SQLite cursor read/write counters, `EXPLAIN QUERY PLAN`, and V8 CPU sampling.
- `make tail-json` — live Cloudflare `cpuTime` on production `sensor-001` traffic.

</details>

## Quick start

Every workflow runs via the root [Makefile](Makefile) (`make help`).

```sh
# Firmware (C++17 host tests + multi-board build + USB flash)
cp firmware/air_quality_monitor/secrets.example.h firmware/air_quality_monitor/secrets.h
make fw-test && make fw-build
make fw-flash PORT=/dev/cu.usbmodem2101

# Backend (pinned Rust/Node/Wrangler via Nix flakes in backend/flake.nix)
make backend-install
cp backend/.dev.vars.example backend/.dev.vars
make db-migrate-local && make backend-test && make backend-e2e

# Deploy to Cloudflare (after `wrangler login` & D1 database_id in backend/wrangler.jsonc)
make db-migrate-remote
make secrets-sync SECRETS="INGEST_PASSWORD READ_TOKEN ADMIN_TOKEN PUSHOVER_TOKEN PUSHOVER_USER"
make deploy && make tail
```

<details>
<summary><b>All Makefile targets, secrets, and project layout</b></summary>

- **Secrets:** `firmware/air_quality_monitor/secrets.h` (`SECRET_WIFI_*`, `SECRET_GRAFANA_*`) and Cloudflare Secrets (`INGEST_PASSWORD`, `READ_TOKEN`, `ADMIN_TOKEN`, `PUSHOVER_*`, optional `GRAFANA_*`). Full ops runbook in [backend/README.md](backend/README.md).
- **Key targets:** `make check` (full offline verification), `make test`, `make fw-ports`, `make backend-dev`, `make stub-pushover`, `make bench`, `make bench-workerd`, `make db-info`, `make tail-json`.

```text
.
├── Makefile                    # Firmware, backend, benchmarks, and deploy commands
├── firmware/
│   ├── air_quality_monitor/    # Sketch + src/{config,hal,net,sensors,telemetry}
│   └── test/                   # Host C++17 suites + golden OTLP fixture
├── backend/
│   ├── crates/{model,otlp,alerts,worker,bench}/
│   ├── migrations/             # D1 SQLite schema (WITHOUT ROWID + partial indexes)
│   └── tools/                  # dev-shell, worker-build, 356-check e2e, bench scripts
├── dashboards/
│   └── grafana_dashboard.json  # 25-panel Grafana Cloud dashboard
└── docs/                       # banner.svg, dashboard.svg, architecture.svg, wiring.svg, benchmarks.svg
```

</details>

## API

HTTPS enforced everywhere except `/healthz` and local loopback; credentials verified via constant-time SHA-256.

| Route | Auth | Purpose |
| --- | --- | --- |
| `POST /otlp/v1/metrics` | Basic (`INGEST_PASSWORD`) | Ingest OTLP JSON (≤ 64 KB), run threshold alerts, async Grafana forward |
| `GET /v1/latest` | Bearer (`READ` / `ADMIN`) | Latest sample, online flag (≤ 150 s), active alerts (`?device=` optional) |
| `GET /v1/alerts` | Bearer (`READ` / `ADMIN`) | Active alerts + newest 50 alert events |
| `GET / PUT / DELETE /v1/alerts/rules[/{id}]` | Bearer (`ADMIN`) | Manage `threshold`, `offline`, and `missing` alert rules |
| `POST /v1/alerts/test` | Bearer (`ADMIN`) | Send a test Pushover notification |
| `GET /healthz` | Public | Liveness check (`{"status":"ok"}`) |

<details>
<summary><b>All 17 metrics &amp; alert engine semantics</b></summary>

- **Metrics** ([metrics.rs](backend/crates/model/src/metrics.rs)): `temperature_celsius`, `humidity_percent`, `pm1_0_mass`, `pm2_5_mass`, `pm4_0_mass`, `pm10_mass`, `pm0_5_count`, `pm1_0_count`, `pm2_5_count`, `pm4_0_count`, `pm10_count`, `typical_particle_size`, `sps30_fan_cleaning_age`, `sps30_device_status`, `case_fan_speed`, `wifi_rssi`, `heap_free` (unknown metrics stored in `samples.extra`).
- **Alert engine** ([alerts/src/lib.rs](backend/crates/alerts/src/lib.rs)): `threshold` (`ok → pending → firing → clearing → ok` with hysteresis & hold), `offline` (5-min cron, resolves on next packet), `missing` (online devices only). Pushover events are CAS-claimed and retried up to 1 h on `5xx`.

</details>

## Notes & known limits

- **Made with AI:** most code, tests, benchmarks, diagrams, and docs were authored with AI coding agents (Claude Code and Antigravity) under the author's direction; verified via C++/Rust/e2e suites and live hardware telemetry rather than line-by-line manual audit.
- **Known limits:** sized for a single home node; no built-in web UI (uses Grafana Cloud + JSON API); credentials compiled in flash with no OTA; no on-device offline ring buffer; Pushover templates/validation messages are currently in Russian; cold Wasm isolates on Workers Free can occasionally spike above `10 ms` (warm runs stay at `2–3 ms`).

<p align="center"><sub>ESP32-C6 · SHT45 · SPS30 · Noctua 5 V PWM · Cloudflare Workers + D1 · Grafana Cloud</sub></p>
