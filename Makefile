# Air Quality Monitor — root task runner
# Run `make` or `make help` to list available targets.

.DEFAULT_GOAL := help

BOARD           ?= esp32:esp32:XIAO_ESP32C6:PartitionScheme=huge_app
PORT            ?= /dev/cu.usbmodem2101
SKETCH          := firmware/air_quality_monitor
DEV_SHELL       := sh backend/tools/dev-shell.sh
DEV_SHELL_FLAKE := $(CURDIR)/backend/target/dev-shell
NIX_ARDUINO     := nix shell --inputs-from "path:$(DEV_SHELL_FLAKE)" nixpkgs\#arduino-cli -c
D1_DB_NAME      := aqm
SECRETS         ?=

.PHONY: \
	help test check \
	fw-test fw-build fw-flash fw-ports \
	backend-install backend-test backend-clippy backend-fmt backend-build \
	backend-dev backend-e2e stub-pushover stub-grafana \
	bench bench-size bench-startup bench-d1 bench-workerd \
	db-migrate-local db-migrate-remote db-list-remote db-info \
	deploy tail tail-json secrets-list secrets-sync

##@ General / CI

help: ## Show available targets
	@awk 'BEGIN { FS = ":.*## "; printf "\nUsage:\n  make <target> [VAR=value]\n" } \
		/^##@ / { printf "\n%s\n", substr($$0, 5); next } \
		/^[a-zA-Z0-9_.-]+:.*## / { printf "  %-20s %s\n", $$1, $$2 }' $(MAKEFILE_LIST)
	@printf "\nVariables:\n"
	@printf "  %-20s %s\n" "BOARD" "ESP32 FQBN (default: $(BOARD))"
	@printf "  %-20s %s\n" "PORT" "Serial port for flashing (default: $(PORT))"
	@printf "  %-20s %s\n" "SECRETS" "Keychain secret names for secrets-sync (space-separated)"
	@printf "\n"

test: fw-test backend-test ## Run firmware host tests and Rust workspace tests

check: fw-test backend-fmt backend-clippy backend-test fw-build backend-build ## Full offline verification

##@ Firmware

fw-test: ## Run C++ host unit tests
	sh firmware/test/run_host_tests.sh

fw-build: ## Compile firmware for all supported boards
	@if command -v arduino-cli >/dev/null 2>&1; then \
		sh firmware/test/build_all.sh; \
	else \
		mkdir -p "$(DEV_SHELL_FLAKE)" && cp backend/flake.nix backend/flake.lock "$(DEV_SHELL_FLAKE)/" && \
		$(NIX_ARDUINO) sh firmware/test/build_all.sh; \
	fi

fw-flash: ## Compile and flash firmware to BOARD on PORT
	@if [ ! -f "$(SKETCH)/secrets.h" ]; then \
		echo "Error: $(SKETCH)/secrets.h not found." >&2; \
		echo "Copy $(SKETCH)/secrets.example.h to $(SKETCH)/secrets.h and fill in your credentials." >&2; \
		exit 1; \
	fi
	@set -eu; \
	tmp="$$(mktemp -d)"; \
	chmod 700 "$$tmp"; \
	trap 'rm -rf "$$tmp"' EXIT; \
	trap 'exit 130' INT; \
	trap 'exit 143' TERM; \
	mkdir -p "$$tmp/tmp" "$$tmp/build"; \
	if command -v arduino-cli >/dev/null 2>&1; then \
		export TMPDIR="$$tmp/tmp"; \
		arduino-cli compile --fqbn "$(BOARD)" --warnings all --build-path "$$tmp/build" "$(SKETCH)"; \
		arduino-cli upload -p "$(PORT)" --fqbn "$(BOARD)" --input-dir "$$tmp/build"; \
	else \
		mkdir -p "$(DEV_SHELL_FLAKE)" && cp backend/flake.nix backend/flake.lock "$(DEV_SHELL_FLAKE)/"; \
		$(NIX_ARDUINO) sh -eu -c ' \
			export TMPDIR="$$1/tmp"; \
			arduino-cli compile --fqbn "$$2" --warnings all --build-path "$$1/build" "$$3"; \
			arduino-cli upload -p "$$4" --fqbn "$$2" --input-dir "$$1/build" \
		' _ "$$tmp" "$(BOARD)" "$(SKETCH)" "$(PORT)"; \
	fi

fw-ports: ## List connected serial boards
	@if command -v arduino-cli >/dev/null 2>&1; then \
		arduino-cli board list; \
	else \
		mkdir -p "$(DEV_SHELL_FLAKE)" && cp backend/flake.nix backend/flake.lock "$(DEV_SHELL_FLAKE)/" && \
		$(NIX_ARDUINO) arduino-cli board list; \
	fi

##@ Backend (Rust & Worker)

backend-install: ## Install Node/Wrangler dev dependencies
	$(DEV_SHELL) npm ci

backend-test: ## Run Rust workspace unit tests
	$(DEV_SHELL) cargo test --workspace

backend-clippy: ## Run clippy with -D warnings across all targets
	$(DEV_SHELL) cargo clippy --workspace --all-targets -- -D warnings

backend-fmt: ## Check Rust formatting
	$(DEV_SHELL) cargo fmt --all -- --check

backend-build: ## Build Cloudflare Worker Wasm bundle
	$(DEV_SHELL) npm run build

backend-dev: ## Start local wrangler dev server
	$(DEV_SHELL) npm run dev

backend-e2e: ## Run full local end-to-end test suite
	$(DEV_SHELL) npm run test:e2e

stub-pushover: ## Run local Pushover stub server
	$(DEV_SHELL) npm run stub:pushover

stub-grafana: ## Run local Grafana OTLP stub server
	$(DEV_SHELL) npm run stub:grafana

##@ Benchmarks

bench: bench-size bench-startup bench-d1 ## Run all benchmarks (size, startup, D1)

bench-size: ## Measure Worker Wasm + JS bundle size
	$(DEV_SHELL) npm run bench:size

bench-startup: ## Measure cold-start latency
	$(DEV_SHELL) npm run bench:startup

bench-d1: ## Measure D1 query plans and daily row read/write budget
	$(DEV_SHELL) npm run bench:d1

bench-workerd: ## Measure workerd runtime benchmark with CPU profile
	$(DEV_SHELL) npm run bench:workerd

##@ Database (D1)

db-migrate-local: ## Apply D1 migrations to local wrangler state
	$(DEV_SHELL) npm run db:migrate

db-migrate-remote: ## Apply D1 migrations to remote Cloudflare D1
	$(DEV_SHELL) npx wrangler d1 migrations apply DB --remote

db-list-remote: ## Check remote D1 migration status
	$(DEV_SHELL) npx wrangler d1 migrations list DB --remote

db-info: ## Inspect remote D1 database info
	$(DEV_SHELL) npx wrangler d1 info $(D1_DB_NAME)

##@ Cloudflare Ops

deploy: ## Build and deploy Worker to Cloudflare
	$(DEV_SHELL) npx wrangler deploy

tail: ## Stream live Worker logs
	$(DEV_SHELL) npx wrangler tail --format pretty

tail-json: ## Stream live Worker logs as JSON
	$(DEV_SHELL) npx wrangler tail --format json

secrets-list: ## List configured Worker secret names
	$(DEV_SHELL) npx wrangler secret list

secrets-sync: ## Upload Worker secrets from macOS Keychain (SECRETS="NAME ...")
	@if [ -z "$(SECRETS)" ]; then \
		echo 'Usage: make secrets-sync SECRETS="NAME [NAME ...]"' >&2; \
		echo 'Example: make secrets-sync SECRETS="INGEST_PASSWORD READ_TOKEN ADMIN_TOKEN PUSHOVER_TOKEN PUSHOVER_USER"' >&2; \
		exit 2; \
	fi
	$(DEV_SHELL) node tools/secrets-from-keychain.mjs $(SECRETS)
