# Task runner for the home-hub workspace. Run `make help` for the list.

CARGO ?= cargo

.DEFAULT_GOAL := help
.PHONY: help check fmt fmt-check clippy test doc dev-up dev-down test-integration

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

dev-up: ## Start the local dev stack and apply migrations (WP2)
	@echo "dev-up: not built yet, it arrives with WP2" >&2; exit 1

dev-down: ## Stop the local dev stack (WP2)
	@echo "dev-down: not built yet, it arrives with WP2" >&2; exit 1

test-integration: ## Router integration tests against the dev stack (WP3)
	@echo "test-integration: not built yet, it arrives with WP3" >&2; exit 1
