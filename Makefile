# Task runner for the home-hub workspace. Run `make help` for the list.

CARGO ?= cargo

.DEFAULT_GOAL := help
.PHONY: help check fmt fmt-check clippy test dev-up dev-down test-integration

help: ## List the targets
	@awk 'BEGIN {FS = ":.*## "} /^[a-zA-Z_-]+:.*## / {printf "  %-18s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

# Cargo refuses to run on a workspace with no members, so `check` skips the
# cargo steps in that one case. Any other manifest error still fails.
# TODO(WP1): remove this guard once telemetry-spec is the first member.
check: ## fmt, clippy and tests: must pass before every commit
	@meta=$$($(CARGO) metadata --no-deps --format-version 1) || exit 1; \
	case "$$meta" in \
		*'"packages":[]'*) \
			echo "check: the workspace has no crates yet, nothing to check" ;; \
		*) \
			$(MAKE) --no-print-directory fmt-check clippy test ;; \
	esac

fmt: ## Format every crate in place
	$(CARGO) fmt --all

fmt-check:
	$(CARGO) fmt --all --check

clippy:
	$(CARGO) clippy --workspace --all-targets -- -D warnings

test:
	$(CARGO) test --workspace

dev-up: ## Start the local dev stack and apply migrations (WP2)
	@echo "dev-up: not built yet, it arrives with WP2" >&2; exit 1

dev-down: ## Stop the local dev stack (WP2)
	@echo "dev-down: not built yet, it arrives with WP2" >&2; exit 1

test-integration: ## Router integration tests against the dev stack (WP3)
	@echo "test-integration: not built yet, it arrives with WP3" >&2; exit 1
