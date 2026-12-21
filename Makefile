# Task runner for the home-hub workspace. Run `make help` for the list.

CARGO ?= cargo

.DEFAULT_GOAL := help
.PHONY: history-import test-import bench fake-modbus sim archive-sync golden-fixtures test-golden help check fmt fmt-check clippy test doc image acl export-mapping dev-up dev-up-ha dev-up-router dev-down dev-reset dev-ps test-db test-integration test-acl deploy-rehearse deploy-rehearse-down

help: ## List the targets
	@awk 'BEGIN {FS = ":.*## "} /^[a-zA-Z_-]+:.*## / {printf "  %-18s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

check: fmt-check clippy test doc ## fmt, clippy, tests and docs: must pass before every commit

fmt: ## Format every crate in place
	$(CARGO) fmt --all

fmt-check:
	$(CARGO) fmt --all --check

clippy:
	$(CARGO) clippy --workspace --all-targets -- -D warnings

test:
	$(CARGO) test --workspace

# Broken links in the docs fail the check, like any other warning.
doc:
	RUSTDOCFLAGS="-D warnings" $(CARGO) doc --workspace --no-deps --quiet

# --- The router image --------------------------------------------------------

# The Pi is arm64. Apple silicon builds that natively.
IMAGE_PLATFORM ?= linux/arm64

image: ## Build the router image (which also holds the migrate tool)
	docker buildx build --platform $(IMAGE_PLATFORM) -f router/Dockerfile -t home-hub/router --load .

# --- The inverter's import mapping ---------------------------------------------

export-mapping: ## Write the inverter's rename table to devices/sigen-core/fields.json
	$(CARGO) run --quiet -p sigen-core --bin export-mapping > devices/sigen-core/fields.json

# --- The old logger's archive ------------------------------------------------

# Date prefixes in the archive's file names (Pi local time), or `manifests`.
DAYS ?=
IMPORT_ARGS ?=

archive-sync: .env ## Copy days of the old S3 archive to ../data/sigen-archive (DAYS="20261018 202611")
	tools/sigen-archive/sync.sh $(DAYS)

history-import: .env ## Import the archive into the dev database (IMPORT_ARGS="--before UTC --from DAY --to DAY")
	$(WITH_ENV) $(CARGO) run --quiet --release -p history-import -- $(IMPORT_ARGS)

test-import: dev-up ## Import a fixture into the dev database and check it (needs Docker)
	$(WITH_ENV) $(CARGO) test -p history-import --test dev_database -- --ignored

golden-fixtures: ## Cut the golden test fixtures again, and decode them with the old decode.py
	tools/sigen-archive/decode-py.sh fixtures

test-golden: ## Check sigen-core against the old decode.py over every synced day (needs the archive)
	tools/sigen-archive/decode-py.sh days
	$(CARGO) test -p sigen-archive --test golden -- --ignored

# --- The bench: fake inverter and simulated firmware ---------------------------

FAKE_ARGS ?= replay --archive ../data/sigen-archive --start 2026-10-17T23:00:00Z
SIM_ARGS ?=

fake-modbus: ## Run the fake inverter on 127.0.0.1:15020 (FAKE_ARGS says what it serves)
	$(CARGO) run --quiet -p fake-modbus -- $(FAKE_ARGS)

sim: .env ## Run the simulated firmware against fake-modbus and the dev broker (SIM_ARGS for options)
	$(WITH_ENV) $(CARGO) run --quiet -p sigen-sim -- $(SIM_ARGS)

bench: ## The end-to-end bench test, BENCH_MINUTES long (default 60). Needs Docker and 20261018 synced
	$(MAKE) dev-up-ha
	dev/ha-setup.sh
	$(WITH_ENV) $(CARGO) test -p sigen-sim --test bench -- --ignored --nocapture

# --- Broker access rules -----------------------------------------------------

acl: ## Regenerate the brokers' acl_files from the router configs
	$(CARGO) run --quiet -p acl-gen -- dev/router.toml > dev/mosquitto/acl_file
	$(CARGO) run --quiet -p acl-gen -- deploy/router.toml > deploy/mosquitto/acl_file

test-acl: ## Check the generated ACL in a real Mosquitto (needs Docker)
	$(CARGO) test -p acl-gen --test real_mosquitto -- --ignored

# --- The Pi's stack, rehearsed on this machine ---------------------------------

deploy-rehearse: image ## Start deploy/ with throwaway values and check it (needs Docker)
	deploy/scripts/rehearse up
	deploy/scripts/rehearse check

deploy-rehearse-down: ## Stop the rehearsal and delete its data
	deploy/scripts/rehearse down

# --- Local dev stack ---------------------------------------------------------

COMPOSE_DEV = docker compose --env-file .env -f dev/compose.yaml
# Runs a command with the values from .env in its environment.
WITH_ENV = set -a && . ./.env && set +a &&

.env: ## Create .env with random dev passwords (only if there isn't one)
	./dev/make-env.sh

dev-up: .env ## Start the local dev stack and apply migrations
	$(COMPOSE_DEV) up -d --build --wait
	$(WITH_ENV) $(CARGO) run --quiet -p migrate

dev-up-ha: .env ## The same, plus Home Assistant
	$(COMPOSE_DEV) --profile ha up -d --build --wait
	$(WITH_ENV) $(CARGO) run --quiet -p migrate

dev-up-router: image dev-up ## The same, plus the router running as its container
	$(COMPOSE_DEV) --profile router up -d --build router

dev-down: ## Stop the local dev stack, keeping its data
	$(COMPOSE_DEV) --profile ha --profile router down

dev-reset: ## Stop the local dev stack and delete its data
	$(COMPOSE_DEV) --profile ha --profile router down --volumes

dev-ps: ## Show the dev stack's containers
	$(COMPOSE_DEV) --profile ha --profile router ps

test-db: ## Database tests: run the migrations on a fresh container (needs Docker)
	$(CARGO) test -p migrate --test fresh_database -- --ignored

test-integration: dev-up ## Router integration tests against the dev stack (needs Docker)
	$(WITH_ENV) $(CARGO) test -p router --test integration -- --ignored --test-threads=1
